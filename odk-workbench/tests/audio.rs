//! Reading recordings to play them in the app.
use odk_workbench::audio;
use rodio::Source;
use std::{
    path::{Path, PathBuf},
    time::Duration,
};

/// Three seconds of a 440 Hz tone, or the start of an AMR file.
fn tone(kind: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(format!("tone.{kind}"))
}

#[test]
fn recordings_play_from_any_point() {
    for kind in ["m4a", "mp3", "flac", "ogg"] {
        let lasts = audio::duration(&tone(kind)).unwrap().unwrap();
        assert!(
            (lasts.as_secs_f64() - 3.0).abs() < 0.2,
            "{kind} lasts {lasts:?}"
        );
        for (from, left) in [(0.0, 3.0), (2.0, 1.0), (0.5, 2.5)] {
            let sound = audio::open(&tone(kind), Duration::from_secs_f64(from)).unwrap();
            let per_second = sound.sample_rate().get() as f64 * f64::from(sound.channels().get());
            let samples: Vec<f64> = sound.map(f64::from).collect();
            let played = samples.len() as f64 / per_second;
            assert!(
                (played - left).abs() < 0.2,
                "{kind} from {from} s played {played} s"
            );
            assert!(samples.iter().any(|sample| sample.abs() > 0.05), "{kind}");
        }
    }
}

#[test]
fn other_formats_are_left_to_the_systems_player() {
    let error = audio::duration(&tone("amr")).unwrap_err();
    assert!(error.to_string().contains("can't be played"), "{error:#}");
}
