const PIECE: usize = 720;
const STEP: usize = PIECE / 2;
const SEARCH: usize = 180;

pub struct Stretch {
    rate: f32,
    held: Vec<f32>,
    at: f32,
    tail: Vec<f32>,
}

impl Stretch {
    pub fn new(rate_pct: u16) -> Self {
        Self {
            rate: f32::from(rate_pct) / 100.0,
            held: Vec::new(),
            at: 0.0,
            tail: Vec::new(),
        }
    }

    pub fn push(&mut self, sound: &[f32], out: &mut Vec<f32>) {
        if self.rate == 1.0 {
            out.extend_from_slice(sound);
            return;
        }
        self.held.extend_from_slice(sound);
        while self.at as usize + SEARCH + PIECE <= self.held.len() {
            let begin = self.best(self.at as usize);
            let piece = &self.held[begin..begin + PIECE];
            if self.tail.is_empty() {
                out.extend_from_slice(&piece[..STEP]);
            } else {
                out.extend(piece[..STEP].iter().zip(&self.tail).enumerate().map(
                    |(i, (new, old))| {
                        let share = 0.5
                            - 0.5 * (std::f32::consts::PI * (i as f32 + 0.5) / STEP as f32).cos();
                        new * share + old * (1.0 - share)
                    },
                ));
            }
            self.tail = piece[STEP..].to_vec();
            self.at += STEP as f32 * self.rate;
        }
        let used = (self.at as usize)
            .saturating_sub(SEARCH)
            .min(self.held.len());
        self.held.drain(..used);
        self.at -= used as f32;
    }

    pub fn finish(&mut self, out: &mut Vec<f32>) {
        if self.rate == 1.0 {
            return;
        }
        self.push(&[0.0; PIECE + SEARCH], out);
        *self = Self {
            rate: self.rate,
            held: Vec::new(),
            at: 0.0,
            tail: Vec::new(),
        };
    }

    fn best(&self, at: usize) -> usize {
        if self.tail.is_empty() {
            return at;
        }
        let from = at.saturating_sub(SEARCH);
        let likeness = |begin: usize| {
            let piece = &self.held[begin..begin + STEP];
            let both: f32 = piece.iter().zip(&self.tail).map(|(a, b)| a * b).sum();
            let own: f32 = piece.iter().map(|v| v * v).sum();
            both / (own + 1e-6).sqrt()
        };
        (from..=at + SEARCH)
            .max_by(|a, b| likeness(*a).total_cmp(&likeness(*b)))
            .unwrap_or(at)
    }
}
