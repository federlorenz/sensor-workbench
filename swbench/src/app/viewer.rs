//! The media viewer: a window showing the file a media cell names, a photo
//! drawn in it and any other file opened in the system's default app, with
//! Previous and Next through the same column in the table's other rows.
use super::player::Recording;
use anyhow::Result;
use eframe::egui;
use sensor_workbench::{desktop::CellLink, ingest::ScanCancellation, model::Revision};
use std::{
    path::PathBuf,
    sync::{mpsc, Arc},
    time::Duration,
};
use swbench::{
    central::Session,
    dataset::Origin,
    form::MediaKind,
    media::{Fetch, MediaStore, NeedsSignIn},
};

/// The longest side a photo is drawn at; larger ones are scaled down.
const LARGEST_SIDE: u32 = 4096;
/// How many rows a step reads at a time, looking for the next file.
const STEP_ROWS: usize = 256;

pub struct Viewer {
    link: CellLink,
    kind: MediaKind,
    origin: Origin,
    store: MediaStore,
    workspace: PathBuf,
    revision: Arc<Revision>,
    /// The dataset's file, which may keep its media in it.
    dataset: Option<PathBuf>,
    /// The row and file shown.
    row: usize,
    name: String,
    loading: Option<mpsc::Receiver<Result<Loaded>>>,
    shown: Option<Result<Shown, Failed>>,
    stepping: Option<mpsc::Receiver<Result<Option<Step>>>>,
    /// Drawn at its own size rather than fitted to the window.
    actual_size: bool,
}

/// A row stepped to, with the file it names.
type Step = (usize, String);

struct Loaded {
    path: PathBuf,
    image: Option<egui::ColorImage>,
    /// For a recording: how long it lasts if it says, or why the app can't
    /// play it.
    audio: Option<Result<Option<Duration>, String>>,
}

struct Shown {
    path: PathBuf,
    texture: Option<egui::TextureHandle>,
    recording: Option<Result<Recording, String>>,
}

struct Failed {
    message: String,
    /// The server to sign in to, when that is what it needs.
    sign_in: Option<String>,
}

/// What a viewer asks of the app.
pub enum Request {
    /// Sign in to this server, to download the file.
    SignIn(String),
}

impl Viewer {
    pub fn new(
        link: CellLink,
        kind: MediaKind,
        origin: Origin,
        store: MediaStore,
        workspace: PathBuf,
        revision: Arc<Revision>,
        dataset: Option<PathBuf>,
    ) -> Self {
        Self {
            dataset,
            row: link.row,
            name: link.value.clone(),
            link,
            kind,
            origin,
            store,
            workspace,
            revision,
            loading: None,
            shown: None,
            stepping: None,
            actual_size: false,
        }
    }

    /// Whether it shows a cell of this column of this view.
    pub fn shows(&self, link: &CellLink, workspace: &std::path::Path) -> bool {
        self.workspace == workspace
            && self.link.column == link.column
            && self.link.view == link.view
    }

    /// The dataset the files are of, which may no longer be the one shown.
    pub fn origin(&self) -> &Origin {
        &self.origin
    }

    /// Show another cell of the same column.
    pub fn go_to(&mut self, link: CellLink) {
        self.row = link.row;
        self.name = link.value.clone();
        self.link = link;
        self.shown = None;
        self.loading = None;
    }

    /// Load the file shown, with `session` for its server if signed in.
    fn load(&mut self, ctx: &egui::Context, session: Option<Session>) {
        let (send, loading) = mpsc::channel();
        let (store, origin, workspace, revision, dataset) = (
            self.store.clone(),
            self.origin.clone(),
            self.workspace.clone(),
            Arc::clone(&self.revision),
            self.dataset.clone(),
        );
        let (column, name, kind) = (self.link.column.clone(), self.name.clone(), self.kind);
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let loaded = (|| {
                let fetch = Fetch {
                    store: &store,
                    origin: &origin,
                    dataset: dataset.as_deref(),
                    session: session.as_ref(),
                    workspace: &workspace,
                    revision: &revision,
                };
                let path = fetch.file(&column, &name, &ScanCancellation::default())?;
                let is_image =
                    kind == MediaKind::Image || MediaKind::of_file_name(&name) == MediaKind::Image;
                let image = if is_image { Some(decode(&path)?) } else { None };
                let is_audio =
                    kind == MediaKind::Audio || MediaKind::of_file_name(&name) == MediaKind::Audio;
                let audio = is_audio
                    .then(|| swbench::audio::duration(&path).map_err(|error| format!("{error:#}")));
                Ok(Loaded { path, image, audio })
            })();
            let _ = send.send(loaded);
            ctx.request_repaint();
        });
        self.loading = Some(loading);
    }

    /// Look for the next row (or the one before) with a file in the column.
    fn step(&mut self, ctx: &egui::Context, forward: bool) {
        let (send, stepping) = mpsc::channel();
        let reader = self.link.reader.clone();
        let from = self.row;
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let found = (|| {
                let rows = reader.row_count();
                let mut start = if forward { from + 1 } else { from };
                loop {
                    let range = if forward {
                        if start >= rows {
                            return Ok(None);
                        }
                        start..(start + STEP_ROWS).min(rows)
                    } else {
                        if start == 0 {
                            return Ok(None);
                        }
                        start.saturating_sub(STEP_ROWS)..start
                    };
                    let values = reader.read(range.clone())?;
                    let mut found = values
                        .into_iter()
                        .enumerate()
                        .map(|(offset, value)| (range.start + offset, value))
                        .filter(|(_, value)| !value.is_empty());
                    let hit = if forward {
                        found.next()
                    } else {
                        found.next_back()
                    };
                    if hit.is_some() {
                        return Ok(hit);
                    }
                    start = if forward { range.end } else { range.start };
                }
            })();
            let _ = send.send(found);
            ctx.request_repaint();
        });
        self.stepping = Some(stepping);
    }

    /// Draw it; returns whether it stays open, and what it asks of the app.
    pub fn show(
        &mut self,
        ctx: &egui::Context,
        session: Option<Session>,
    ) -> (bool, Option<Request>) {
        if self.shown.is_none() && self.loading.is_none() {
            self.load(ctx, session);
        }
        if let Some(loading) = &self.loading {
            match loading.try_recv() {
                Ok(loaded) => {
                    self.loading = None;
                    self.shown = Some(match loaded {
                        Ok(Loaded { path, image, audio }) => Ok(Shown {
                            recording: audio.map(|audio| {
                                audio.map(|duration| Recording::new(path.clone(), duration))
                            }),
                            texture: image.map(|image| {
                                ctx.load_texture(
                                    format!("odk-media-{}", path.display()),
                                    image,
                                    egui::TextureOptions::LINEAR,
                                )
                            }),
                            path,
                        }),
                        Err(error) => Err(Failed {
                            sign_in: error
                                .downcast_ref::<NeedsSignIn>()
                                .map(|needs| needs.url.clone()),
                            message: format!("{error:#}"),
                        }),
                    });
                }
                Err(mpsc::TryRecvError::Empty) => {
                    ctx.request_repaint_after(Duration::from_millis(100))
                }
                Err(mpsc::TryRecvError::Disconnected) => self.loading = None,
            }
        }
        if let Some(stepping) = &self.stepping {
            match stepping.try_recv() {
                Ok(found) => {
                    self.stepping = None;
                    match found {
                        Ok(Some((row, name))) => {
                            self.row = row;
                            self.name = name;
                            self.shown = None;
                            self.loading = None;
                        }
                        Ok(None) => {}
                        Err(error) => {
                            self.shown = Some(Err(Failed {
                                message: format!("{error:#}"),
                                sign_in: None,
                            }))
                        }
                    }
                }
                Err(mpsc::TryRecvError::Empty) => {
                    ctx.request_repaint_after(Duration::from_millis(100))
                }
                Err(mpsc::TryRecvError::Disconnected) => self.stepping = None,
            }
        }

        let mut open = true;
        let mut request = None;
        let (mut previous, mut next) = (false, false);
        let title = format!("{} ({})", self.link.column, kind_name(self.kind));
        let screen = ctx.screen_rect();
        egui::Window::new(title)
            .id(egui::Id::new("odk_media_viewer"))
            .open(&mut open)
            .default_size([760.0, (screen.height() - 160.0).clamp(240.0, 600.0)])
            .max_height(screen.height() - 60.0)
            .default_pos(screen.center() - egui::vec2(380.0, screen.height() / 2.0 - 70.0))
            .resizable(true)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.strong(&self.name);
                    ui.weak(format!(
                        "row {} of {}",
                        self.row + 1,
                        self.link.reader.row_count()
                    ));
                });
                ui.separator();
                // The window's header, the file's line and the buttons take
                // about this much; the rest is the photo's.
                let footer = 34.0;
                let height = (ui.available_height() - footer)
                    .min(screen.height() - 230.0)
                    .max(120.0);
                let room = egui::vec2(ui.available_width(), height);
                match &mut self.shown {
                    None => {
                        // Centred in the photo's room: a justified layout
                        // would widen the window to the screen.
                        ui.allocate_ui(room, |ui| {
                            ui.vertical_centered(|ui| {
                                ui.add_space(room.y / 2.0 - 10.0);
                                ui.spinner();
                            });
                        });
                    }
                    Some(Err(failed)) => {
                        ui.allocate_ui(room, |ui| {
                            ui.vertical_centered(|ui| {
                                ui.add_space(room.y / 3.0);
                                ui.colored_label(ui.visuals().error_fg_color, &failed.message);
                                if let Some(url) = &failed.sign_in {
                                    if ui.button("Sign in…").clicked() {
                                        request = Some(Request::SignIn(url.clone()));
                                    }
                                }
                            });
                        });
                    }
                    Some(Ok(Shown {
                        texture: Some(texture),
                        ..
                    })) => {
                        let size = texture.size_vec2();
                        egui::ScrollArea::both()
                            .max_height(room.y)
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                let drawn = if self.actual_size {
                                    size
                                } else {
                                    let scale = (room.x / size.x).min(room.y / size.y).min(1.0);
                                    size * scale
                                };
                                ui.vertical_centered(|ui| {
                                    ui.add(egui::Image::from_texture(
                                        egui::load::SizedTexture::new(texture.id(), drawn),
                                    ));
                                });
                            });
                    }
                    Some(Ok(Shown {
                        recording: Some(Ok(recording)),
                        ..
                    })) => {
                        ui.allocate_ui(room, |ui| {
                            ui.set_min_size(room);
                            ui.add_space(room.y / 3.0);
                            recording.show(ui);
                        });
                    }
                    Some(Ok(Shown {
                        recording: Some(Err(why)),
                        ..
                    })) => {
                        ui.allocate_ui(room, |ui| {
                            ui.vertical_centered(|ui| {
                                ui.add_space(room.y / 3.0);
                                ui.label("A recording: open it in your system's player.");
                                ui.weak(why.as_str());
                            });
                        });
                    }
                    Some(Ok(Shown { texture: None, .. })) => {
                        ui.allocate_ui(room, |ui| {
                            ui.vertical_centered(|ui| {
                                ui.add_space(room.y / 3.0);
                                ui.label(match self.kind {
                                    MediaKind::Video => "A video: open it in your system's player.",
                                    _ => "A file: open it in your system's default app.",
                                });
                            });
                        });
                    }
                }
                ui.separator();
                ui.horizontal(|ui| {
                    let idle = self.stepping.is_none();
                    previous = ui
                        .add_enabled(idle && self.row > 0, egui::Button::new("◀ Previous"))
                        .on_hover_text("The row before with a file in this column")
                        .clicked();
                    next = ui
                        .add_enabled(idle, egui::Button::new("Next ▶"))
                        .on_hover_text("The next row with a file in this column")
                        .clicked();
                    ui.separator();
                    let path = match &self.shown {
                        Some(Ok(shown)) => Some(shown.path.clone()),
                        _ => None,
                    };
                    if matches!(
                        &self.shown,
                        Some(Ok(Shown {
                            texture: Some(_),
                            ..
                        }))
                    ) {
                        ui.toggle_value(&mut self.actual_size, "Actual size")
                            .on_hover_text("Draw the photo at its own size, or fit it");
                    }
                    if ui
                        .add_enabled(path.is_some(), egui::Button::new("Open in default app"))
                        .clicked()
                    {
                        if let Some(path) = &path {
                            open_in_system(path);
                        }
                    }
                    if ui
                        .add_enabled(path.is_some(), egui::Button::new("Save a copy…"))
                        .clicked()
                    {
                        if let Some(path) = &path {
                            save_copy(path, &self.name);
                        }
                    }
                });
            });
        if previous {
            self.step(ctx, false);
        } else if next {
            self.step(ctx, true);
        }
        (open, request)
    }
}

fn kind_name(kind: MediaKind) -> &'static str {
    match kind {
        MediaKind::Image => "photo",
        MediaKind::Audio => "recording",
        MediaKind::Video => "video",
        MediaKind::File => "file",
    }
}

/// A photo, scaled down if larger than the largest side drawn.
fn decode(path: &std::path::Path) -> Result<egui::ColorImage> {
    use anyhow::Context;
    let mut image = image::ImageReader::open(path)?
        .with_guessed_format()?
        .decode()
        .with_context(|| format!("Could not read {} as a picture", path.display()))?;
    if image.width().max(image.height()) > LARGEST_SIDE {
        image = image.thumbnail(LARGEST_SIDE, LARGEST_SIDE);
    }
    let rgba = image.to_rgba8();
    let size = [rgba.width() as usize, rgba.height() as usize];
    Ok(egui::ColorImage::from_rgba_unmultiplied(
        size,
        rgba.as_raw(),
    ))
}

fn open_in_system(path: &std::path::Path) {
    let _ = open::that_detached(path);
}

fn save_copy(path: &std::path::Path, name: &str) {
    if let Some(target) = rfd::FileDialog::new().set_file_name(name).save_file() {
        let _ = std::fs::copy(path, target);
    }
}
