//! Playing a recording in the media viewer: play and pause, where it is, and
//! moving to another point.
use anyhow::{Context, Result};
use eframe::egui;
use odk_workbench::audio;
use std::{
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};

/// A recording that can be played. Dropping it stops the sound.
pub struct Recording {
    path: PathBuf,
    /// How long it lasts, if the file says.
    duration: Option<Duration>,
    /// Where it is when nothing plays, and where playing started from.
    from: Duration,
    playing: Option<Playing>,
    /// Where the slider is being dragged to, in seconds.
    dragged: Option<f64>,
    error: Option<String>,
}

struct Playing {
    player: rodio::Player,
    /// The sound output was lost, such as unplugged headphones.
    lost: Arc<AtomicBool>,
    // Dropped last: the player plays through it.
    _output: rodio::MixerDeviceSink,
}

impl Recording {
    pub fn new(path: PathBuf, duration: Option<Duration>) -> Self {
        Self {
            path,
            duration,
            from: Duration::ZERO,
            playing: None,
            dragged: None,
            error: None,
        }
    }

    fn position(&self) -> Duration {
        let position = match &self.playing {
            Some(playing) => self.from + playing.player.get_pos(),
            None => self.from,
        };
        self.duration
            .map_or(position, |duration| position.min(duration))
    }

    /// Play from `from`. The sound is opened again at that point rather than
    /// moved while it plays, which would wait on an output that may be gone.
    fn play(&mut self, from: Duration) {
        self.playing = None;
        self.from = from;
        self.error = None;
        match start(&self.path, from) {
            Ok(playing) => self.playing = Some(playing),
            Err(error) => self.error = Some(format!("{error:#}")),
        }
    }

    fn is_playing(&self) -> bool {
        self.playing
            .as_ref()
            .is_some_and(|playing| !playing.player.is_paused())
    }

    pub fn show(&mut self, ui: &mut egui::Ui) {
        if let Some(playing) = &self.playing {
            if playing.lost.load(Ordering::Relaxed) {
                self.from = self.position();
                self.playing = None;
                self.error = Some("The sound output is gone. Play to use the current one.".into());
            } else if playing.player.empty() {
                // Played to its end: Play starts again.
                self.playing = None;
                self.from = Duration::ZERO;
            }
        }
        let playing = self.is_playing();
        let position = self.position();
        let mut seconds = self.dragged.unwrap_or(position.as_secs_f64());
        ui.horizontal(|ui| {
            let label = if playing { "⏸ Pause" } else { "▶ Play" };
            let button = egui::Button::new(label).min_size(egui::vec2(76.0, 0.0));
            if ui.add(button).clicked() {
                match &self.playing {
                    Some(sound) if playing => sound.player.pause(),
                    Some(sound) => sound.player.play(),
                    // From the start again when it stands at the end.
                    None if self.duration.is_some_and(|end| self.from >= end) => {
                        self.play(Duration::ZERO)
                    }
                    None => self.play(self.from),
                }
            }
            let Some(duration) = self.duration else {
                ui.monospace(clock(seconds));
                return;
            };
            let total = duration.as_secs_f64();
            let times = format!("{} / {}", clock(seconds), clock(total));
            ui.spacing_mut().slider_width = (ui.available_width() - 120.0).max(80.0);
            let slider = ui
                .add(egui::Slider::new(&mut seconds, 0.0..=total).show_value(false))
                .on_hover_text("Drag to another point");
            ui.monospace(times);
            if slider.dragged() {
                self.dragged = Some(seconds);
            } else if slider.drag_stopped() || slider.changed() {
                self.dragged = None;
                let to = Duration::from_secs_f64(seconds.clamp(0.0, total));
                if playing {
                    self.play(to);
                } else {
                    self.playing = None;
                    self.from = to;
                }
            }
        });
        if let Some(error) = &self.error {
            ui.colored_label(ui.visuals().error_fg_color, error);
        }
        if self.is_playing() {
            ui.ctx().request_repaint_after(Duration::from_millis(100));
        }
    }
}

fn start(path: &std::path::Path, from: Duration) -> Result<Playing> {
    let sound = audio::open(path, from)?;
    let lost = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&lost);
    let mut output = rodio::DeviceSinkBuilder::from_default_device()
        .context("No sound output was found")?
        .with_error_callback(move |error: rodio::cpal::Error| {
            use rodio::cpal::ErrorKind;
            if matches!(
                error.kind(),
                ErrorKind::DeviceNotAvailable | ErrorKind::StreamInvalidated
            ) {
                flag.store(true, Ordering::Relaxed);
            }
        })
        .open_sink_or_fallback()
        .context("The sound output could not be opened")?;
    output.log_on_drop(false);
    let player = rodio::Player::connect_new(output.mixer());
    player.append(sound);
    Ok(Playing {
        player,
        lost,
        _output: output,
    })
}

/// Seconds as minutes and seconds, with hours when there are any.
fn clock(seconds: f64) -> String {
    let seconds = seconds.max(0.0) as u64;
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn times_read_as_a_players() {
        assert_eq!(super::clock(0.0), "0:00");
        assert_eq!(super::clock(65.9), "1:05");
        assert_eq!(super::clock(3725.0), "1:02:05");
    }
}
