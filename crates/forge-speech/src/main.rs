#![cfg_attr(windows, windows_subsystem = "windows")]

use std::io::{BufReader, stdin, stdout};

fn main() {
    forge_speech::talk::run(
        BufReader::new(stdin()),
        stdout(),
        || Box::new(forge_speech::pc::Pc::default()),
        forge_speech::brain::load,
    );
}
