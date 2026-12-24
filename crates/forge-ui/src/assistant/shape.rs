use std::f32::consts::{FRAC_PI_2, TAU};
use std::sync::Arc;
use std::time::Duration;

use egui::epaint::{Mesh, Shape as Paint, Vertex};
use egui::{Color32, Painter, Pos2, Vec2, vec2};

use crate::theme::Theme;

const RINGS: usize = 46;
const SPOKES: usize = 160;
const STOPS: usize = 8;
const TICKS: usize = 108;
const MARK: usize = 9;
const HALF: usize = TICKS / 2;
const RING_AT: f32 = 1.17;
const VOICE_TICK: f32 = 0.23;
const MOUTH: usize = 30;
const QUIET: f32 = 0.02;
pub const REACH: f32 = 1.46;
const CROWDED: f32 = 44.0;
const MAX_ARCS: u8 = 3;
const FRAME: Duration = Duration::from_millis(33);
const LONGEST_STEP: f32 = 0.1;
const TICK_SECONDS: f32 = 0.030;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Mood {
    Resting,
    Listening { level: f32 },
    Thinking,
    Working { running: u8, own_turn: bool },
    Speaking { level: f32 },
    NeedsYou,
    Failed,
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct MoodFacts {
    pub waiting: bool,
    pub voice: Option<f32>,
    pub failed: bool,
    pub own_turn: bool,
    pub tool_running: bool,
    pub chats_running: usize,
    pub typing: bool,
}

pub fn mood(facts: &MoodFacts) -> Mood {
    if facts.waiting {
        return Mood::NeedsYou;
    }
    if let Some(level) = facts.voice {
        return Mood::Speaking { level };
    }
    if facts.failed {
        return Mood::Failed;
    }
    if facts.chats_running > 0 || facts.tool_running {
        return Mood::Working {
            running: u8::try_from(facts.chats_running.max(1))
                .unwrap_or(MAX_ARCS)
                .min(MAX_ARCS),
            own_turn: facts.own_turn,
        };
    }
    if facts.own_turn {
        return Mood::Thinking;
    }
    if facts.typing {
        return Mood::Listening { level: 0.0 };
    }
    Mood::Resting
}

pub fn next_frame(mood: Mood, still: bool, focused: bool) -> Option<Duration> {
    if still {
        return None;
    }
    match mood {
        Mood::Speaking { .. } => Some(FRAME),
        Mood::Listening { level } if level > QUIET => Some(FRAME),
        Mood::Thinking | Mood::Working { own_turn: true, .. } if focused => Some(FRAME),
        _ => None,
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Pose {
    heat: f32,
    down: f32,
    grey: f32,
    pace: f32,
    spin: f32,
    speaking: f32,
    listening: f32,
    thinking: f32,
    working: f32,
    needs: f32,
    failed: f32,
}

impl Pose {
    const REST: Self = Self {
        heat: 0.62,
        down: 0.0,
        grey: 0.0,
        pace: 0.0,
        spin: 0.0,
        speaking: 0.0,
        listening: 0.0,
        thinking: 0.0,
        working: 0.0,
        needs: 0.0,
        failed: 0.0,
    };

    fn of(mood: Mood) -> Self {
        let rest = Self::REST;
        match mood {
            Mood::Resting => rest,
            Mood::Listening { .. } => Self {
                heat: 0.75,
                down: 1.0,
                listening: 1.0,
                ..rest
            },
            Mood::Thinking => Self {
                heat: 0.80,
                pace: 0.9,
                spin: 1.0,
                thinking: 1.0,
                ..rest
            },
            Mood::Working { own_turn, .. } => Self {
                heat: 0.84,
                pace: if own_turn { 0.9 } else { 0.0 },
                spin: if own_turn { 0.32 } else { 0.0 },
                working: 1.0,
                ..rest
            },
            Mood::Speaking { .. } => Self {
                heat: 0.90,
                pace: 1.3,
                speaking: 1.0,
                ..rest
            },
            Mood::NeedsYou => Self {
                heat: 0.80,
                down: 0.6,
                needs: 1.0,
                ..rest
            },
            Mood::Failed => Self {
                heat: 0.50,
                grey: 1.0,
                failed: 1.0,
                ..rest
            },
        }
    }

    fn parts(&mut self) -> [&mut f32; 11] {
        [
            &mut self.heat,
            &mut self.down,
            &mut self.grey,
            &mut self.pace,
            &mut self.spin,
            &mut self.speaking,
            &mut self.listening,
            &mut self.thinking,
            &mut self.working,
            &mut self.needs,
            &mut self.failed,
        ]
    }

    fn follow(&mut self, mut target: Self, dt: f32) -> bool {
        const SECONDS: f32 = 0.11;
        const CLOSE: f32 = 0.004;
        let share = 1.0 - (-dt / SECONDS).exp();
        let mut moving = false;
        for (now, goal) in self.parts().into_iter().zip(target.parts()) {
            let gap = *goal - *now;
            if gap.abs() <= CLOSE {
                *now = *goal;
            } else {
                *now += gap * share;
                moving = true;
            }
        }
        moving
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Tones {
    hot: [[f32; 3]; STOPS],
    grey: [[f32; 3]; STOPS],
}

fn rgb(colour: Color32) -> [f32; 3] {
    [colour.r(), colour.g(), colour.b()].map(f32::from)
}

fn blend(from: [f32; 3], to: [f32; 3], t: f32) -> [f32; 3] {
    std::array::from_fn(|i| from[i] + (to[i] - from[i]) * t)
}

fn along(stops: &[[f32; 3]; STOPS], at: f32) -> [f32; 3] {
    let at = at.clamp(0.0, 1.0) * (STOPS - 1) as f32;
    let below = (at as usize).min(STOPS - 2);
    blend(stops[below], stops[below + 1], at - below as f32)
}

fn solid(colour: [f32; 3]) -> Color32 {
    let [r, g, b] = colour.map(|channel| channel.round().clamp(0.0, 255.0) as u8);
    crate::theme::premultiplied(r, g, b, u8::MAX)
}

impl Tones {
    fn new(theme: &Theme) -> Self {
        let c = &theme.colors;
        let iron = rgb(if theme.dark { c.bg } else { c.text_strong });
        let (ember, light, bone, ash) = (
            rgb(c.ember),
            rgb(c.ember_light),
            rgb(c.bone),
            rgb(c.text_disabled),
        );
        let (cooled, dull) = if theme.dark {
            ([0.86, 0.70, 0.46, 0.18], 0.80)
        } else {
            ([0.38, 0.31, 0.20, 0.07], 0.40)
        };
        let [rim, dark, warm, glow] = cooled.map(|share| blend(ember, iron, share));
        Self {
            hot: [
                rim,
                dark,
                warm,
                glow,
                ember,
                light,
                blend(light, bone, 0.38),
                blend(light, bone, 0.72),
            ],
            grey: std::array::from_fn(|i| {
                let t = i as f32 / (STOPS - 1) as f32;
                blend(blend(ash, iron, dull), blend(ash, bone, 0.35), t)
            }),
        }
    }

    fn at(&self, heat: f32, grey: f32) -> Color32 {
        let hot = along(&self.hot, heat);
        if grey <= 0.0 {
            return solid(hot);
        }
        solid(blend(hot, along(&self.grey, 0.9 * heat), grey))
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Inks {
    tones: Tones,
    ground: Color32,
    faint: Color32,
    accent: Color32,
    bright: Color32,
    needs: Color32,
    failed: Color32,
}

impl Inks {
    fn new(theme: &Theme) -> Self {
        let c = &theme.colors;
        let faint = if theme.dark { 0.25 } else { 0.35 };
        Self {
            tones: Tones::new(theme),
            ground: c.panel,
            faint: c.selected.lerp_to_gamma(c.text_disabled, faint),
            accent: c.accent,
            bright: c.ember_light,
            needs: c.warn,
            failed: c.error,
        }
    }
}

fn wave(x: f32) -> f32 {
    let turns = x * (1.0 / TAU);
    let whole = (turns + 0.5f32.copysign(turns)) as i32 as f32;
    let t = 2.0 * (turns - whole);
    let y = 4.0 * t * (1.0 - t.abs());
    y * (0.775 + 0.225 * y.abs())
}

fn smooth(from: f32, to: f32, x: f32) -> f32 {
    let t = ((x - from) / (to - from)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[derive(Clone, Copy)]
struct Spot {
    at: Vec2,
    skin: Vec2,
    light: f32,
    open: f32,
}

impl Spot {
    fn new(at: Vec2) -> Self {
        let z = (1.0 - at.length_sq()).max(0.0).sqrt();
        let lit = (0.68 * z - 0.45 * at.x - 0.58 * at.y).max(0.0);
        Self {
            at,
            skin: at / (0.5 + 0.5 * z),
            light: 0.15 * lit * lit - 0.08 * smooth(0.1, 1.0, 0.5 * at.x + 0.86 * at.y),
            open: 0.16 + 0.84 * smooth(0.0, 0.75, z),
        }
    }

    fn all() -> Vec<Self> {
        let mut spots = vec![Self::new(Vec2::ZERO)];
        for ring in 1..=RINGS {
            let share = ring as f32 / RINGS as f32;
            let far = 0.5 * (share + (share * FRAC_PI_2).sin());
            spots.extend(
                (0..SPOKES)
                    .map(|spoke| Vec2::angled(TAU * spoke as f32 / SPOKES as f32))
                    .map(|way| Self::new(way * far)),
            );
        }
        spots
    }
}

struct Source {
    at: Vec2,
    tight: f32,
    power: f32,
}

struct Heat {
    time: f32,
    voice: f32,
    stir: f32,
    gain: f32,
    sources: [Source; 3],
}

impl Heat {
    fn new(time: f32, voice: f32, gain: f32, down: f32) -> Self {
        let t = time;
        let source = |x: f32, y: f32, size: f32, power: f32| Source {
            at: vec2(x, y),
            tight: 0.42 / (size * size),
            power,
        };
        Self {
            time,
            voice,
            stir: 0.085 + 0.03 * voice,
            gain: gain * (1.0 + 0.20 * voice),
            sources: [
                source(
                    -0.26 + 0.14 * (0.50 * t).sin(),
                    -0.26 + 0.48 * down + 0.10 * (0.63 * t + 1.0).cos(),
                    0.34 + 0.04 * voice,
                    0.74 + 0.10 * voice,
                ),
                source(
                    0.40 + 0.16 * (0.41 * t + 2.0).cos(),
                    0.22 + 0.16 * down + 0.18 * (0.52 * t + 4.0).sin(),
                    0.30 + 0.08 * voice,
                    0.24 + 0.26 * voice,
                ),
                source(
                    -0.16 + 0.26 * (0.37 * t + 5.0).sin(),
                    0.50 + 0.12 * (0.44 * t + 3.0).cos(),
                    0.26 + 0.08 * voice,
                    0.16 + 0.28 * voice,
                ),
            ],
        }
    }

    fn at(&self, spot: &Spot) -> f32 {
        const KNEE: f32 = 0.50;
        const ABOVE: f32 = 0.34;
        let (t, stir) = (self.time, self.stir);
        let Vec2 { x: mut u, y: mut v } = spot.skin;
        u += stir * wave(2.9 * v + 0.9 * t);
        v += stir * wave(2.6 * u - 0.7 * t + 1.3);
        u += 0.55 * stir * wave(6.1 * v - 1.3 * t + 2.1);
        v += 0.55 * stir * wave(5.7 * u + 1.1 * t + 0.4);
        let mut heat = 0.0;
        for source in &self.sources {
            let away = (vec2(u, v) - source.at).length_sq();
            let near = 1.0 / (1.0 + source.tight * away);
            heat += source.power * near * near;
        }
        let bend = 1.5 * wave(2.3 * v - 1.2 * u + 0.5 * t);
        let fold = 1.0 - wave(5.2 * u + 2.4 * v - 0.6 * t + bend).abs();
        let bend = 1.7 * wave(2.7 * u - 0.4 * t);
        let cross = 1.0 - wave(4.3 * v - 3.6 * u + 0.5 * t + bend).abs();
        let folds = fold * fold * fold + 0.38 * cross * cross * cross;
        heat *= self.gain * (0.90 + 0.34 * folds * (0.6 + 0.4 * self.voice));
        if heat > KNEE {
            let over = heat - KNEE;
            heat = KNEE + ABOVE * over / (ABOVE + over);
        }
        (0.10 + heat) * spot.open + spot.light
    }
}

#[derive(Clone, Copy, PartialEq)]
struct Look {
    centre: Pos2,
    radius: f32,
    pixel: f32,
    inks: Inks,
    pose: Pose,
    voice: f32,
    phase: f32,
    spin: f32,
    arcs: u8,
    entered: f32,
    between: f32,
}

pub struct Shape {
    spots: Vec<Spot>,
    ways: [Vec2; TICKS],
    mesh: Arc<Mesh>,
    drawn: Option<Look>,
    pose: Pose,
    voice: f32,
    heard: [f32; HALF + 1],
    between: f32,
    phase: f32,
    spin: f32,
    arcs: u8,
    entered: f32,
    last: Option<f64>,
}

impl Default for Shape {
    fn default() -> Self {
        Self {
            spots: Spot::all(),
            ways: std::array::from_fn(|tick| {
                Vec2::angled(TAU * tick as f32 / TICKS as f32 - FRAC_PI_2)
            }),
            mesh: Arc::default(),
            drawn: None,
            pose: Pose::REST,
            voice: 0.0,
            heard: [0.0; HALF + 1],
            between: 0.0,
            phase: 1.7,
            spin: 0.6,
            arcs: 0,
            entered: 0.0,
            last: None,
        }
    }
}

impl std::fmt::Debug for Shape {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Shape").field("pose", &self.pose).finish()
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Place {
    pub centre: Pos2,
    pub radius: f32,
}

impl Shape {
    pub fn enter(&mut self) {
        self.entered = 0.0;
        self.last = None;
        self.pose = Pose::REST;
        self.silence();
    }

    fn silence(&mut self) {
        self.voice = 0.0;
        self.heard = [0.0; HALF + 1];
        self.between = 0.0;
    }

    pub(crate) fn advance(&mut self, mood: Mood, now: f64, still: bool) -> bool {
        let dt = self
            .last
            .map_or(1.0 / 60.0, |last| (now - last) as f32)
            .clamp(0.0, LONGEST_STEP);
        self.last = Some(now);
        if let Mood::Working { running, .. } = mood {
            self.arcs = running;
        }
        if still {
            self.pose = Pose::of(mood);
            self.silence();
            self.entered = 1.0;
            return false;
        }
        let mut moving = self.pose.follow(Pose::of(mood), dt);
        let level = match mood {
            Mood::Speaking { level } => level.clamp(0.0, 1.0),
            Mood::Listening { level } if level > QUIET => level.clamp(0.0, 1.0),
            _ => 0.0,
        };
        let seconds = if level > self.voice { 0.030 } else { 0.075 };
        self.voice += (level - self.voice) * (1.0 - (-dt / seconds).exp());
        self.between += dt / TICK_SECONDS;
        while self.between >= 1.0 {
            self.between -= 1.0;
            self.heard.rotate_right(1);
            self.heard[0] = self.voice;
        }
        if self.pose.speaking > 0.0 || self.voice > 0.004 {
            moving = true;
        } else {
            self.silence();
        }
        self.entered = (self.entered + dt / 0.2).min(1.0);
        self.phase += dt * self.pose.pace;
        self.spin = (self.spin + dt * self.pose.spin * 2.4) % TAU;
        if self.phase > 1e4 {
            self.phase = 1.7;
        }
        moving || self.entered < 1.0
    }

    pub fn show(
        &mut self,
        painter: &Painter,
        place: Place,
        mood: Mood,
        still: bool,
        focused: bool,
        theme: &Theme,
    ) -> Option<Duration> {
        let now = painter.ctx().input(|input| input.time);
        let easing = self.advance(mood, now, still);
        self.paint(painter, place, theme);
        match next_frame(mood, still, focused) {
            Some(pace) => Some(pace),
            None => easing.then_some(Duration::ZERO),
        }
    }

    pub(crate) fn paint(&mut self, painter: &Painter, place: Place, theme: &Theme) {
        let look = Look {
            centre: place.centre,
            radius: place.radius,
            pixel: 1.0 / painter.ctx().pixels_per_point(),
            inks: Inks::new(theme),
            pose: self.pose,
            voice: self.voice,
            phase: self.phase,
            spin: self.spin,
            arcs: self.arcs,
            entered: self.entered,
            between: self.between,
        };
        if self.drawn != Some(look) {
            self.drawn = Some(look);
            if Arc::get_mut(&mut self.mesh).is_none() {
                self.mesh = Arc::default();
            }
            let mut mesh = std::mem::take(&mut self.mesh);
            if let Some(mesh) = Arc::get_mut(&mut mesh) {
                mesh.vertices.clear();
                self.body(mesh, &look);
                self.ticks(mesh, &look);
                if mesh.indices.is_empty() {
                    join(mesh);
                }
            }
            self.mesh = mesh;
        }
        painter.add(Paint::Mesh(Arc::clone(&self.mesh)));
    }

    fn body(&self, mesh: &mut Mesh, look: &Look) {
        let entered = ease_out(self.entered);
        let radius = look.radius * (0.90 + 0.10 * entered) * (1.0 + 0.012 * self.voice);
        let gain = self.pose.heat * (0.55 + 0.45 * entered);
        let heat = Heat::new(self.phase, self.voice, gain, self.pose.down);
        let inner = radius - 0.5 * look.pixel;
        for spot in &self.spots {
            let ink = look.inks.tones.at(heat.at(spot), self.pose.grey);
            let at = look.centre + spot.at * inner;
            mesh.vertices.push(Vertex::untextured(at, ink));
        }
        let outside = radius + 0.5 * look.pixel;
        for spot in &self.spots[self.spots.len() - SPOKES..] {
            let at = look.centre + spot.at * outside;
            mesh.vertices.push(Vertex::untextured(at, look.inks.ground));
        }
    }

    fn wave_at(&self, side: usize) -> f32 {
        let value = match side {
            0 => self.voice,
            _ => {
                let (newer, older) = (self.heard[side - 1], self.heard[side]);
                newer + (older - newer) * (1.0 - self.between)
            }
        };
        value.powf(1.15)
    }

    fn heard_at(&self, side: usize) -> f32 {
        self.wave_at(side) * (1.0 - 0.45 * side as f32 / HALF as f32) * self.pose.speaking
    }

    fn mouth_at(&self, side: usize) -> f32 {
        let below = HALF - side;
        if below >= MOUTH || self.pose.listening <= 0.0 {
            return 0.0;
        }
        self.wave_at(below) * (1.0 - below as f32 / MOUTH as f32) * self.pose.listening
    }

    fn ticks(&self, mesh: &mut Mesh, look: &Look) {
        let (pose, inks) = (&self.pose, &look.inks);
        let shown = ease_out(self.entered);
        let start = RING_AT - 0.05 * (1.0 - shown);
        let half = (0.008 * look.radius).clamp(0.6, 0.8);
        let core = (half - 0.5 * look.pixel).max(0.0);
        let edge = half + 0.5 * look.pixel;
        let faint = inks.ground.lerp_to_gamma(inks.faint, shown);
        let lit = |angle: f32, from: f32, sweep: f32| {
            let into = (angle - from).rem_euclid(TAU);
            if into < sweep {
                smooth(0.0, sweep, into)
            } else {
                (1.0 - (into - sweep) / 0.12).max(0.0)
            }
        };
        for (tick, way) in self.ways.iter().enumerate() {
            let side = tick.min(TICKS - tick);
            let angle = TAU * tick as f32 / TICKS as f32;
            let mut long = if tick % MARK == 0 { 0.060 } else { 0.035 };
            let mut inward = 0.0;
            let mut ink = faint;
            let voice = self.heard_at(side).max(self.mouth_at(side));
            if voice > 0.0 {
                long += VOICE_TICK * voice;
                let hot = inks.accent.lerp_to_gamma(inks.bright, voice);
                ink = ink.lerp_to_gamma(hot, (2.4 * voice).min(1.0));
            }
            if pose.thinking > 0.0 {
                let on = pose.thinking * lit(angle, self.spin, 1.5);
                long += 0.05 * on;
                ink = ink.lerp_to_gamma(inks.accent, on);
            }
            if pose.working > 0.0 {
                let parts = self.arcs.max(2);
                let slot = TAU / f32::from(parts);
                let on = (0..parts)
                    .map(|part| lit(angle, self.spin + slot * f32::from(part), 0.75))
                    .fold(0.0, f32::max)
                    * pose.working;
                long += 0.045 * on;
                ink = ink.lerp_to_gamma(inks.accent, on);
            }
            if pose.listening > 0.0 {
                let on = pose.listening * smooth(0.35, 1.0, way.y);
                inward = 0.05 * on;
                long += 0.02 * on;
                ink = ink.lerp_to_gamma(inks.accent, on);
            }
            if pose.needs > 0.0 {
                long += 0.02 * pose.needs;
                ink = ink.lerp_to_gamma(inks.needs, pose.needs);
            }
            if pose.failed > 0.0 && side < 5 {
                long += 0.05 * pose.failed;
                ink = ink.lerp_to_gamma(inks.failed, pose.failed);
            }
            if look.radius < CROWDED && tick % 2 == 1 {
                long = 0.0;
                ink = inks.ground;
            }
            let across = way.rot90();
            for far in [start - inward, start + long] {
                let middle = look.centre + *way * (far * look.radius);
                for (off, ink) in [
                    (-edge, inks.ground),
                    (-core, ink),
                    (core, ink),
                    (edge, inks.ground),
                ] {
                    mesh.vertices
                        .push(Vertex::untextured(middle + across * off, ink));
                }
            }
        }
    }

    pub fn vertices(&self) -> usize {
        self.mesh.vertices.len()
    }
}

fn join(mesh: &mut Mesh) {
    let spokes = SPOKES as u32;
    for spoke in 0..spokes {
        mesh.add_triangle(0, 1 + spoke, 1 + (spoke + 1) % spokes);
    }
    let mut strip = |a: u32, b: u32, c: u32, d: u32| {
        mesh.add_triangle(a, b, c);
        mesh.add_triangle(c, b, d);
    };
    for ring in 0..RINGS as u32 {
        let (near, far) = (1 + ring * spokes, 1 + (ring + 1) * spokes);
        for spoke in 0..spokes {
            let next = (spoke + 1) % spokes;
            strip(near + spoke, far + spoke, near + next, far + next);
        }
    }
    let ticks = 1 + (RINGS as u32 + 1) * spokes;
    for tick in 0..TICKS as u32 {
        let first = ticks + 8 * tick;
        for part in first..first + 3 {
            strip(part, part + 4, part + 1, part + 5);
        }
    }
}

fn ease_out(t: f32) -> f32 {
    1.0 - (1.0 - t).powi(3)
}
