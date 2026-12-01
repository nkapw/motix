//! Closed-form deterministic particle simulation with no inter-frame state.
//!
//! Particle `i` is emitted at `birth_t = i / rate`, and its kinematics, size,
//! color, and alpha are computed analytically from `t - birth_t`. Per-particle
//! variation uses a stateless SplitMix64 integer hash of `(seed, i)` so results
//! are bit-identical across platforms and evaluation orders.

/// Maximum number of simultaneously alive particles (`rate * life + 1`),
/// enforced during upfront validation in `scene-json`.
pub const MAX_PARTICLES: u32 = 20_000;

/// Resolved particle emitter parameters with parsed RGBA colors.
#[derive(Debug, Clone)]
pub struct ParticleSpec {
    /// Emission rate in particles per second.
    pub rate: f32,
    /// Particle lifetime in seconds.
    pub life: f32,
    /// Minimum initial speed in pixels per second.
    pub speed_min: f32,
    /// Maximum initial speed in pixels per second.
    pub speed_max: f32,
    /// Base emission angle in screen degrees (`0` = right, `-90` = up).
    pub angle_deg: f32,
    /// Symmetric angular spread around `angle_deg` in degrees (`±spread_deg`).
    pub spread_deg: f32,
    /// Radius at birth in pixels.
    pub size_start: f32,
    /// Radius at end of life in pixels.
    pub size_end: f32,
    /// Constant acceleration `[x, y]` in pixels per second squared.
    pub gravity: [f32; 2],
    /// Straight RGBA color at birth.
    pub color_start: [f32; 4],
    /// Straight RGBA color at end of life.
    pub color_end: [f32; 4],
    /// Edge softness factor (`0` = hard circle).
    pub softness: f32,
    /// Deterministic hash seed for pattern variation.
    pub seed: u32,
    /// Closed-form curl/turbulence displacement amplitude in pixels (`0` = disabled).
    pub turbulence: f32,
    /// Turbulence oscillation frequency in Hz.
    pub turbulence_freq: f32,
}

/// A live particle sampled at time `t`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Particle {
    pub pos: [f32; 2],
    pub size: f32,
    /// Straight RGBA color with fade-in/out alpha applied.
    pub color: [f32; 4],
    pub softness: f32,
}

/// Deterministic 64-bit integer hash of two words.
pub fn hash_pair(a: u64, b: u64) -> u64 {
    mix64(a ^ b.wrapping_add(0x9e37_79b9_7f4a_7c15))
}

/// SplitMix64 finalizer using pure integer arithmetic.
fn mix64(mut x: u64) -> u64 {
    x = x.wrapping_mul(0xff51_afd7_ed55_8ccd);
    x ^= x >> 33;
    x = x.wrapping_mul(0xc4ce_b9fe_1a85_ec53);
    x ^= x >> 33;
    x = x.wrapping_mul(0xff51_afd7_ed55_8ccd);
    x ^= x >> 33;
    x
}

/// Maps the upper 24 bits of a hash into `[0.0, 1.0)`.
fn unit_float(h: u64) -> f32 {
    (h >> 40) as f32 / (1u64 << 24) as f32
}

/// Samples all live particles at time `t` from a stationary emitter origin.
pub fn sample_particles(spec: &ParticleSpec, origin: [f32; 2], t: f64) -> Vec<Particle> {
    sample_particles_with_trail(spec, |_| origin, t)
}

/// Samples all live particles at time `t`, evaluating the emitter origin at
/// each particle's birth timestamp (`birth_t = i / rate`) so moving emitters
/// produce natural trails while remaining closed-form and deterministic.
pub fn sample_particles_with_trail<F>(
    spec: &ParticleSpec,
    origin_at: F,
    t: f64,
) -> Vec<Particle>
where
    F: Fn(f64) -> [f32; 2],
{
    let rate = (spec.rate.max(1e-6)) as f64;
    let life = spec.life as f64;
    // Particle i is alive when 0 <= t - i / rate <= life.
    let i_start = (((t - life) * rate).ceil().max(0.0)) as u64;
    let i_end = ((t * rate).floor().max(0.0)) as u64;
    let mut out = Vec::new();
    let seed = spec.seed as u64;
    for i in i_start..=i_end {
        let birth_t = i as f64 / rate;
        let age = t - birth_t;
        if !(0.0..=life).contains(&age) {
            continue;
        }
        let origin = origin_at(birth_t);
        let u = (age / life) as f32;
        let r_angle = unit_float(hash_pair(seed, i));
        let r_speed = unit_float(hash_pair(seed ^ 0x1234_5678_9abc_def0, i));
        let r_phase = unit_float(hash_pair(seed.wrapping_add(0x0abc_de12), i));
        let angle = (spec.angle_deg + (r_angle - 0.5) * 2.0 * spec.spread_deg).to_radians();
        let speed = spec.speed_min + (spec.speed_max - spec.speed_min) * r_speed;
        let (sin, cos) = angle.sin_cos();
        let ag = age as f32;
        let (turb_x, turb_y) = if spec.turbulence > 0.0 {
            let r_tx = unit_float(hash_pair(seed ^ 0x517c_c1b7_2722_0a95, i)) * std::f32::consts::TAU;
            let r_ty = unit_float(hash_pair(seed ^ 0x94d0_49bb_1331_11eb, i)) * std::f32::consts::TAU;
            let w = std::f32::consts::TAU * spec.turbulence_freq.max(0.01);
            // Ramp turbulence smoothly from 0 at birth so emitter origin stays exact.
            let amp = spec.turbulence * u.sqrt();
            (
                amp * ((w * ag + r_tx).sin() + 0.5 * (w * 1.73 * ag + r_ty).cos()),
                amp * ((w * ag + r_ty).cos() - 0.5 * (w * 1.37 * ag + r_tx).sin()),
            )
        } else {
            (0.0, 0.0)
        };
        let pos = [
            origin[0] + cos * speed * ag + 0.5 * spec.gravity[0] * ag * ag + turb_x,
            origin[1] + sin * speed * ag + 0.5 * spec.gravity[1] * ag * ag + turb_y,
        ];
        let size = spec.size_start + (spec.size_end - spec.size_start) * u;
        let alpha_anim = (4.0 * u * (1.0 - u)).clamp(0.0, 1.0) * (0.85 + 0.15 * r_phase);
        let color = [
            lerp_f(spec.color_start[0], spec.color_end[0], u),
            lerp_f(spec.color_start[1], spec.color_end[1], u),
            lerp_f(spec.color_start[2], spec.color_end[2], u),
            lerp_f(spec.color_start[3], spec.color_end[3], u) * alpha_anim,
        ];
        out.push(Particle {
            pos,
            size,
            color,
            softness: spec.softness,
        });
    }
    out
}

fn lerp_f(a: f32, b: f32, p: f32) -> f32 {
    a + (b - a) * p
}

#[cfg(test)]
mod tests {
    use super::*;

    fn default_spec() -> ParticleSpec {
        ParticleSpec {
            rate: 10.0,
            life: 1.0,
            speed_min: 40.0,
            speed_max: 120.0,
            angle_deg: -90.0,
            spread_deg: 30.0,
            size_start: 5.0,
            size_end: 2.0,
            gravity: [0.0, 80.0],
            color_start: [1.0, 0.8, 0.4, 1.0],
            color_end: [1.0, 0.3, 0.3, 1.0],
            softness: 0.5,
            seed: 7,
            turbulence: 0.0,
            turbulence_freq: 1.5,
        }
    }

    #[test]
    fn hash_and_unit_float_are_deterministic_and_bounded() {
        for i in 0..64u64 {
            let h = hash_pair(0xdead_beef, i);
            assert_eq!(h, hash_pair(0xdead_beef, i));
            let f = unit_float(h);
            assert!((0.0..1.0).contains(&f), "unit float {f} outside [0, 1)");
        }
    }

    #[test]
    fn repeated_sampling_is_bit_identical() {
        let spec = default_spec();
        let a = sample_particles(&spec, [100.0, 200.0], 1.234);
        let b = sample_particles(&spec, [100.0, 200.0], 1.234);
        assert_eq!(a.len(), b.len());
        for (pa, pb) in a.iter().zip(b.iter()) {
            assert_eq!(pa.pos[0].to_bits(), pb.pos[0].to_bits());
            assert_eq!(pa.pos[1].to_bits(), pb.pos[1].to_bits());
            assert_eq!(pa.size.to_bits(), pb.size.to_bits());
            assert_eq!(pa.color, pb.color);
        }
    }

    #[test]
    fn active_window_follows_rate_and_life() {
        let spec = default_spec(); // rate 10/s, life 1s
        // t = 2.0: live indices i = 10..=20 -> 11 particles.
        assert_eq!(sample_particles(&spec, [0.0, 0.0], 2.0).len(), 11);
        // t = 0.05: only i = 0.
        assert_eq!(sample_particles(&spec, [0.0, 0.0], 0.05).len(), 1);
        // t = 0.0: 1 particle at age 0 with zero fade-in alpha.
        let d0 = sample_particles(&spec, [0.0, 0.0], 0.0);
        assert_eq!(d0.len(), 1);
        assert_eq!(d0[0].color[3], 0.0);
    }

    #[test]
    fn zero_spread_kinematics_match_closed_form() {
        let mut spec = default_spec();
        spec.spread_deg = 0.0; // straight up (-90 deg, y-down canvas)
        spec.speed_min = 100.0;
        spec.speed_max = 100.0;
        spec.gravity = [0.0, 0.0];
        spec.rate = 2.0; // t=1.25: i=1 born at 0.5 (age 0.75)
        let p = &sample_particles(&spec, [500.0, 400.0], 1.25)[0];
        assert!((p.pos[0] - 500.0).abs() < 1e-4, "x: {}", p.pos[0]);
        assert!((p.pos[1] - 325.0).abs() < 1e-4, "y: {}", p.pos[1]);

        spec.speed_min = 0.0;
        spec.speed_max = 0.0;
        spec.gravity = [0.0, 160.0];
        let g = &sample_particles(&spec, [500.0, 400.0], 1.25)[0];
        let expected_y = 400.0 + 0.5 * 160.0 * 0.75_f32 * 0.75;
        assert!(
            (g.pos[1] - expected_y).abs() < 1e-3,
            "y: {} vs {}",
            g.pos[1],
            expected_y
        );
    }

    #[test]
    fn size_and_color_interpolate_over_lifetime() {
        let mut spec = default_spec();
        spec.spread_deg = 0.0;
        spec.speed_min = 0.0;
        spec.speed_max = 0.0;
        spec.gravity = [0.0, 0.0];
        spec.rate = 1.0;

        let end = &sample_particles(&spec, [0.0, 0.0], 1.0)[0];
        assert!((end.size - spec.size_end).abs() < 1e-6);
        assert!((end.color[2] - spec.color_end[2]).abs() < 1e-6);

        let mid = &sample_particles(&spec, [0.0, 0.0], 0.5)[0];
        assert!((mid.size - 3.5).abs() < 1e-6, "size: {}", mid.size);
        assert!(mid.color[3] > 0.9, "mid alpha: {}", mid.color[3]);
    }

    #[test]
    fn different_seeds_produce_different_patterns() {
        let mut a = default_spec();
        let mut b = default_spec();
        a.spread_deg = 90.0;
        b.spread_deg = 90.0;
        b.seed = 99;
        let pa = sample_particles(&a, [0.0, 0.0], 0.4);
        let pb = sample_particles(&b, [0.0, 0.0], 0.4);
        assert_eq!(pa.len(), pb.len());
        let diff_count = pa
            .iter()
            .zip(pb.iter())
            .filter(|(x, y)| (x.pos[0] - y.pos[0]).abs() > 1e-3)
            .count();
        assert!(diff_count > 0, "distinct seeds should shift positions");
    }

    #[test]
    fn moving_emitter_leaves_birth_time_trail() {
        let mut spec = default_spec();
        spec.rate = 2.0; // born at t=0.0, 0.5, 1.0
        spec.life = 1.5;
        spec.speed_min = 0.0;
        spec.speed_max = 0.0;
        spec.gravity = [0.0, 0.0];
        let particles = sample_particles_with_trail(&spec, |bt| [100.0 * bt as f32, 50.0], 1.0);
        assert_eq!(particles.len(), 3);
        assert!((particles[0].pos[0] - 0.0).abs() < 1e-4);
        assert!((particles[1].pos[0] - 50.0).abs() < 1e-4);
        assert!((particles[2].pos[0] - 100.0).abs() < 1e-4);
    }
}
