//! Reading recordings to play them: M4A (what ODK Collect records), MP3,
//! WAV, FLAC and Ogg Vorbis. Others, such as the AMR files of Collect's
//! voice-only quality, are left to the system's player.
use anyhow::{Context, Result};
use rodio::{Decoder, Source};
use std::{fs::File, io::BufReader, path::Path, time::Duration};

/// A recording's sound, decoded as it is played.
pub type Sound = Decoder<BufReader<File>>;

/// The sound of the recording at `path`, starting `from` its start.
pub fn open(path: &Path, from: Duration) -> Result<Sound> {
    let file = File::open(path).with_context(|| format!("Could not open {}", path.display()))?;
    let mut sound = Decoder::try_from(file).context("Its format can't be played here")?;
    if !from.is_zero() {
        sound
            .try_seek(from)
            .context("The recording can't be played from there")?;
    }
    Ok(sound)
}

/// Whether the recording at `path` can be played, and how long it lasts if
/// it says.
pub fn duration(path: &Path) -> Result<Option<Duration>> {
    Ok(open(path, Duration::ZERO)?
        .total_duration()
        .filter(|duration| !duration.is_zero()))
}
