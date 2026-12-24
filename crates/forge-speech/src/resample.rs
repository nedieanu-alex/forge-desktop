const REACH: usize = 16;
const EDGE: f64 = 0.92;
const MOST_PHASES: usize = 1024;

pub struct Resampler {
    from: usize,
    to: usize,
    taps: usize,
    phases: usize,
    table: Vec<f32>,
    held: Vec<f32>,
    place: usize,
}

impl Resampler {
    pub fn new(from: u32, to: u32) -> Self {
        let (from, to) = (from.max(1) as usize, to.max(1) as usize);
        let shared = common(from, to);
        let (from, to) = (from / shared, to / shared);
        let narrow = (to as f64 / from as f64).min(1.0) * EDGE;
        let half = if from == to {
            1
        } else {
            (REACH as f64 / narrow).ceil() as usize
        };
        let taps = 2 * half;
        let phases = to.min(MOST_PHASES);
        let mut table = Vec::with_capacity(phases * taps);
        for phase in 0..phases {
            let shift = phase as f64 / phases as f64;
            let row: Vec<f64> = (0..taps)
                .map(|tap| {
                    let x = tap as f64 - (half - 1) as f64 - shift;
                    if from == to {
                        return f64::from(u8::from(x == 0.0));
                    }
                    let wave = std::f64::consts::PI * x * narrow;
                    let sinc = if x == 0.0 { 1.0 } else { wave.sin() / wave };
                    let turn = std::f64::consts::PI * x / half as f64;
                    let window = 0.42 + 0.5 * turn.cos() + 0.08 * (2.0 * turn).cos();
                    sinc * window.max(0.0)
                })
                .collect();
            let sum: f64 = row.iter().sum();
            table.extend(row.iter().map(|v| (v / sum) as f32));
        }
        Self {
            from,
            to,
            taps,
            phases,
            table,
            held: vec![0.0; half - 1],
            place: 0,
        }
    }

    pub fn push(&mut self, sound: &[f32], out: &mut Vec<f32>) {
        if self.from == self.to {
            out.extend_from_slice(sound);
            return;
        }
        self.held.extend_from_slice(sound);
        let mut at = self.place / self.to;
        while at + self.taps <= self.held.len() {
            let phase = (self.place % self.to) * self.phases / self.to;
            let row = &self.table[phase * self.taps..][..self.taps];
            out.push(
                row.iter()
                    .zip(&self.held[at..])
                    .map(|(weight, sample)| weight * sample)
                    .sum(),
            );
            self.place += self.from;
            at = self.place / self.to;
        }
        let used = at.min(self.held.len());
        self.held.drain(..used);
        self.place -= used * self.to;
    }
}

fn common(a: usize, b: usize) -> usize {
    if b == 0 { a } else { common(b, a % b) }
}
