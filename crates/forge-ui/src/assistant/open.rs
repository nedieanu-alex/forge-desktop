const WINDOW_S: f64 = 1.2;

#[derive(Debug, Default, Clone, Copy)]
pub struct LogoPresses {
    at: [f64; 3],
    n: u8,
}

impl LogoPresses {
    pub fn press(&mut self, now: f64) -> bool {
        if self.n == 3 {
            self.at.rotate_left(1);
            self.n = 2;
        }
        self.at[usize::from(self.n)] = now;
        self.n += 1;
        let third = self.n == 3 && now - self.at[0] <= WINDOW_S;
        if third {
            self.n = 0;
        }
        third
    }
}
