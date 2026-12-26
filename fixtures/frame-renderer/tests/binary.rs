//! Runs the built renderer like a user does

use std::process::{Command, Output};

const FRAMES: &str = "\
0 [85, 85, 0, 255, 15, 15, 0, 255, 240, 240, 0, 255, 1, 1, 0, 255]
2 [87, 85, 2, 255, 13, 15, 2, 255, 242, 240, 2, 255, 3, 1, 2, 255]
255 [170, 85, 255, 255, 240, 15, 255, 255, 15, 240, 255, 255, 254, 1, 255, 255]
";

fn render(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_frame-renderer"))
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn a_loaded_texture_gives_the_expected_frames() {
    let texture = concat!(env!("CARGO_MANIFEST_DIR"), "/assets/texture.bin");
    for args in [&[][..], &[texture]] {
        let output = render(args);
        assert!(output.status.success(), "{output:?}");
        assert_eq!(String::from_utf8(output.stdout).unwrap(), FRAMES);
    }
}

#[test]
fn a_missing_texture_is_an_error() {
    let output = render(&["/nonexistent/texture.bin"]);
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
}
