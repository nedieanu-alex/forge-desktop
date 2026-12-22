use forge_core::index::Intent;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Weights {
    pub x: f32,
    pub y: f32,
    pub z: f32,
    pub tau: [f32; 4],
    pub caps: [u16; 4],
    pub hop_decay: f32,
    pub max_hops: u8,
    pub hub_degree: f32,
    pub cut_over: u16,
    pub cut_head: u16,
    pub test_penalty: f32,
    pub lex_pool: u16,
    pub lex_seeds: u16,
    pub siblings: u16,
    pub extra: u16,
    pub sections: u16,
    pub presets: &'static [(Intent, [f32; 3])],
}

pub const WEIGHTS: Weights = Weights {
    x: 0.45,
    y: 0.40,
    z: 0.15,
    tau: [0.22, 0.32, 0.45, 0.62],
    caps: [16, 10, 0, 3],
    hop_decay: 0.65,
    max_hops: 3,
    hub_degree: 6.0,
    cut_over: 150,
    cut_head: 40,
    test_penalty: 0.6,
    lex_pool: 300,
    lex_seeds: 8,
    siblings: 2,
    extra: 30,
    sections: 2,
    presets: &[],
};

pub const WEIGHTS_HASH: &str = "32f093a7c66ef32b";
