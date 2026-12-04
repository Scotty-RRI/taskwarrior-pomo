//! A Perlin-noise flow field rendered as long, tapering streamlines -- the
//! "wood grain" / silk look -- used to fill idle space in the Pomodoro timer
//! view while a session is running. The whole field is retraced from a fixed
//! set of seed points on every render using a slowly advancing `time` value,
//! so the strands gently bend and drift for as long as the timer runs.

use ratatui::style::Color;

/// A streamline segment: `(start, end)` points in field coordinates.
pub type Segment = ((f64, f64), (f64, f64));

const FIELD_W: f64 = 120.0;
const FIELD_H: f64 = 40.0;
const NOISE_SCALE: f64 = 0.035;
// Kept small relative to NOISE_SCALE: the field should drift gracefully over
// the whole pomodoro session rather than visibly jump between ticks.
const TIME_SCALE: f64 = 0.018;
const STEP_LEN: f64 = 0.6;
const STEPS_PER_DIR: usize = 60;
const MARGIN: f64 = 4.0;
const LINE_SPACING: f64 = 15.0;
/// Fraction of a streamline's length spent fading in/out at each end.
const FADE_FRAC: f64 = 0.2;

/// Minimal xorshift64* PRNG so the field doesn't need an external `rand` dependency.
struct Rng(u64);

impl Rng {
  fn new(seed: u64) -> Self {
    Self(seed | 1)
  }

  fn next_u64(&mut self) -> u64 {
    let mut x = self.0;
    x ^= x << 13;
    x ^= x >> 7;
    x ^= x << 17;
    self.0 = x;
    x
  }

  fn next_f64(&mut self) -> f64 {
    (self.next_u64() >> 11) as f64 * (1.0 / 9_007_199_254_740_992.0)
  }

  fn range(&mut self, lo: f64, hi: f64) -> f64 {
    lo + self.next_f64() * (hi - lo)
  }
}

/// Classic ("improved") Perlin gradient noise. The permutation table is shuffled
/// from a seed rather than the canonical reference table -- any well-mixed
/// permutation gives the same qualitative smooth noise.
struct Perlin {
  perm: [u8; 512],
}

impl Perlin {
  fn new(seed: u64) -> Self {
    let mut p: [u8; 256] = [0; 256];
    for (i, v) in p.iter_mut().enumerate() {
      *v = i as u8;
    }
    let mut rng = Rng::new(seed);
    for i in (1..256).rev() {
      let j = (rng.next_u64() as usize) % (i + 1);
      p.swap(i, j);
    }
    let mut perm = [0u8; 512];
    for (i, v) in perm.iter_mut().enumerate() {
      *v = p[i & 255];
    }
    Self { perm }
  }

  fn noise3d(&self, x: f64, y: f64, z: f64) -> f64 {
    fn fade(t: f64) -> f64 {
      t * t * t * (t * (t * 6.0 - 15.0) + 10.0)
    }
    fn lerp(t: f64, a: f64, b: f64) -> f64 {
      a + t * (b - a)
    }
    fn grad(hash: u8, x: f64, y: f64, z: f64) -> f64 {
      let h = hash & 15;
      let u = if h < 8 { x } else { y };
      let v = if h < 4 { y } else if h == 12 || h == 14 { x } else { z };
      (if h & 1 == 0 { u } else { -u }) + (if h & 2 == 0 { v } else { -v })
    }

    let xi = x.floor();
    let yi = y.floor();
    let zi = z.floor();
    let xf = x - xi;
    let yf = y - yi;
    let zf = z - zi;
    let xu = (xi as i64 & 255) as usize;
    let yu = (yi as i64 & 255) as usize;
    let zu = (zi as i64 & 255) as usize;

    let u = fade(xf);
    let v = fade(yf);
    let w = fade(zf);

    let perm = &self.perm;
    let a = perm[xu] as usize + yu;
    let aa = perm[a] as usize + zu;
    let ab = perm[a + 1] as usize + zu;
    let b = perm[xu + 1] as usize + yu;
    let ba = perm[b] as usize + zu;
    let bb = perm[b + 1] as usize + zu;

    lerp(
      w,
      lerp(
        v,
        lerp(u, grad(perm[aa], xf, yf, zf), grad(perm[ba], xf - 1.0, yf, zf)),
        lerp(u, grad(perm[ab], xf, yf - 1.0, zf), grad(perm[bb], xf - 1.0, yf - 1.0, zf)),
      ),
      lerp(
        v,
        lerp(u, grad(perm[aa + 1], xf, yf, zf - 1.0), grad(perm[ba + 1], xf - 1.0, yf, zf - 1.0)),
        lerp(u, grad(perm[ab + 1], xf, yf - 1.0, zf - 1.0), grad(perm[bb + 1], xf - 1.0, yf - 1.0, zf - 1.0)),
      ),
    )
  }
}

fn smoothstep(edge0: f64, edge1: f64, x: f64) -> f64 {
  let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
  t * t * (3.0 - 2.0 * t)
}

/// Brightness profile along a streamline: fades in from the tail, holds, fades
/// out at the head, so every strand tapers to nothing at both ends.
fn fade_profile(t: f64) -> f64 {
  smoothstep(0.0, FADE_FRAC, t).min(smoothstep(0.0, FADE_FRAC, 1.0 - t))
}

/// A field of long, tapering streamlines advected through a time-evolving
/// Perlin noise vector field, intended to be ticked forward in wall-clock
/// seconds and rendered on a `ratatui` `Canvas`.
pub struct FlowField {
  noise: Perlin,
  /// Fixed seed points: `(x, y, peak_brightness)`.
  seeds: Vec<(f64, f64, f64)>,
  time: f64,
}

impl FlowField {
  pub fn new(seed: u64) -> Self {
    let noise = Perlin::new(seed);
    let mut rng = Rng::new(seed ^ 0x9E37_79B9_7F4A_7C15);
    let mut seeds = Vec::new();
    let mut y = 0.0;
    while y <= FIELD_H {
      let mut x = 0.0;
      while x <= FIELD_W {
        let jx = x + rng.range(-LINE_SPACING * 0.4, LINE_SPACING * 0.4);
        let jy = y + rng.range(-LINE_SPACING * 0.4, LINE_SPACING * 0.4);
        let peak = rng.range(0.55, 1.0);
        seeds.push((jx, jy, peak));
        x += LINE_SPACING;
      }
      y += LINE_SPACING;
    }
    Self { noise, seeds, time: 0.0 }
  }

  pub fn tick(&mut self, dt_secs: f64) {
    // Guard against large jumps (e.g. after the timer sat paused for a while).
    let dt = dt_secs.clamp(0.0, 1.0);
    self.time += dt * TIME_SCALE;
  }

  pub fn bounds(&self) -> ([f64; 2], [f64; 2]) {
    ([0.0, FIELD_W], [0.0, FIELD_H])
  }

  fn angle_at(&self, x: f64, y: f64) -> f64 {
    let n = self.noise.noise3d(x * NOISE_SCALE, y * NOISE_SCALE, self.time);
    n * std::f64::consts::PI
  }

  fn trace_dir(&self, start: (f64, f64), reverse: bool) -> Vec<(f64, f64)> {
    let mut pts = Vec::with_capacity(STEPS_PER_DIR);
    let (mut x, mut y) = start;
    for _ in 0..STEPS_PER_DIR {
      let mut angle = self.angle_at(x, y);
      if reverse {
        angle += std::f64::consts::PI;
      }
      x += angle.cos() * STEP_LEN;
      y += angle.sin() * STEP_LEN;
      if x < -MARGIN || x > FIELD_W + MARGIN || y < -MARGIN || y > FIELD_H + MARGIN {
        break;
      }
      pts.push((x, y));
    }
    pts
  }

  /// Traces every streamline and buckets its segments into `tiers` brightness
  /// levels (dimmest first) so the caller can draw each tier as same-colored
  /// `Line` shapes instead of picking a fresh color per segment.
  pub fn render_segments(&self, tiers: usize) -> Vec<Vec<Segment>> {
    let tiers = tiers.max(1);
    let mut buckets: Vec<Vec<Segment>> = vec![Vec::new(); tiers];
    for &(sx, sy, peak) in &self.seeds {
      let mut backward = self.trace_dir((sx, sy), true);
      backward.reverse();
      let forward = self.trace_dir((sx, sy), false);
      let mut line = backward;
      line.push((sx, sy));
      line.extend(forward);

      let len = line.len();
      if len < 2 {
        continue;
      }
      for i in 0..len - 1 {
        let t0 = i as f64 / (len - 1) as f64;
        let t1 = (i + 1) as f64 / (len - 1) as f64;
        let brightness = 0.5 * (fade_profile(t0) + fade_profile(t1)) * peak;
        let tier = ((brightness * (tiers as f64 - 1.0)).round() as usize).min(tiers - 1);
        buckets[tier].push((line[i], line[i + 1]));
      }
    }
    buckets
  }
}

/// Interpolates from a near-black, lightly tinted color up to a near-white
/// color carrying just a whisper of `base`'s hue, as `tier` goes from `0` to
/// `tiers - 1`. Mimics thin bright strands over a dark ground.
pub fn tier_color(base: (u8, u8, u8), tier: usize, tiers: usize) -> Color {
  let t = if tiers <= 1 { 1.0 } else { tier as f64 / (tiers - 1) as f64 };
  let tint = 0.16;
  let dark = (f64::from(base.0) * 0.08, f64::from(base.1) * 0.08, f64::from(base.2) * 0.08);
  let bright = (
    255.0 * (1.0 - tint) + f64::from(base.0) * tint,
    255.0 * (1.0 - tint) + f64::from(base.1) * tint,
    255.0 * (1.0 - tint) + f64::from(base.2) * tint,
  );
  let mix = |a: f64, b: f64| (a + (b - a) * t).clamp(0.0, 255.0) as u8;
  Color::Rgb(mix(dark.0, bright.0), mix(dark.1, bright.1), mix(dark.2, bright.2))
}
