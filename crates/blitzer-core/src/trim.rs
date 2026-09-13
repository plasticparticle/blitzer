//! Lossless (keyframe-accurate) trimming via ffmpeg stream copy.

use crate::error::Result;
use crate::tools;
use std::path::{Path, PathBuf};
use std::process::Command;

pub fn argv(input: &Path, output: &Path, from: Option<&str>, to: Option<&str>, precise: bool) -> Vec<String> {
    let mut v: Vec<String> = vec!["ffmpeg".into(), "-y".into(), "-loglevel".into(), "error".into()];
    if let Some(f) = from {
        v.extend(["-ss".into(), f.into()]);
    }
    v.extend(["-i".into(), input.to_string_lossy().into_owned()]);
    if let Some(t) = to {
        v.extend(["-to".into(), t.into()]);
    }
    if precise {
        v.extend(["-c:v".into(), "libx264".into(), "-preset".into(), "veryfast".into(), "-crf".into(), "18".into(), "-c:a".into(), "copy".into()]);
    } else {
        v.extend(["-c".into(), "copy".into(), "-avoid_negative_ts".into(), "make_zero".into()]);
    }
    v.push(output.to_string_lossy().into_owned());
    v
}

pub fn default_output(input: &Path) -> PathBuf {
    let stem = input.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "trimmed".into());
    let ext = input.extension().map(|e| e.to_string_lossy().into_owned()).unwrap_or_else(|| "mp4".into());
    input.with_file_name(format!("{stem}-trimmed.{ext}"))
}

pub fn trim(input: &Path, output: &Path, from: Option<&str>, to: Option<&str>, precise: bool) -> Result<()> {
    tools::require("ffmpeg", "pacman -S ffmpeg")?;
    let v = argv(input, output, from, to, precise);
    let mut cmd = Command::new(&v[0]);
    cmd.args(&v[1..]);
    tools::run_cmd("ffmpeg", &mut cmd, None).map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn lossless_argv() {
        let v = argv(Path::new("a.mp4"), Path::new("b.mp4"), Some("00:00:05"), Some("00:00:10"), false);
        assert_eq!(v.join(" "), "ffmpeg -y -loglevel error -ss 00:00:05 -i a.mp4 -to 00:00:10 -c copy -avoid_negative_ts make_zero b.mp4");
        assert_eq!(default_output(Path::new("/v/screenrecording-x.mp4")), PathBuf::from("/v/screenrecording-x-trimmed.mp4"));
    }
}
