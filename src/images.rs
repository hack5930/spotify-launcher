//! Loads cover images in the background and keeps them ready to draw.

use std::collections::HashMap;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};

use eframe::egui::{self, Color32, ColorImage, TextureHandle};

use crate::glass::Layers;

/// Marks the cover of the playing song. It is kept big, with layers for the glass.
const BIG: &str = "big ";
/// Other covers are made this small. Playlist covers can be huge.
const CARD: u32 = 300;
const MAX_BYTES: u64 = 8 * 1024 * 1024;
/// Start over after this many, so a long scroll does not fill the memory.
const MAX_KEPT: usize = 600;

struct Cover {
    texture: TextureHandle,
    tint: Color32,
    /// Only for big covers. The glass theme bends them.
    layers: Option<Arc<Layers>>,
}

struct Loaded {
    key: String,
    image: ColorImage,
    layers: Option<Layers>,
}

/// Brightest background that still suits white text, from 0 to 255.
const MAX_LIGHT: f32 = 75.0;

pub struct Images {
    kept: HashMap<String, Option<Cover>>,
    wanted: Sender<String>,
    loaded: Receiver<Loaded>,
}

impl Images {
    pub fn new(ctx: egui::Context) -> Self {
        let (wanted, requests) = channel::<String>();
        let (tx, loaded) = channel();
        // Home shows many covers at once, so a few threads share the work.
        let requests = Arc::new(Mutex::new(requests));
        for _ in 0..4 {
            let (requests, tx, ctx) = (requests.clone(), tx.clone(), ctx.clone());
            std::thread::spawn(move || {
                let agent = crate::api::agent();
                loop {
                    let next = requests.lock().unwrap().recv();
                    let Ok(key) = next else { return };
                    let big = key.starts_with(BIG);
                    let url = key.trim_start_matches(BIG);
                    if let Some((image, layers)) = fetch(&agent, url, big) {
                        let loaded = Loaded { key, image, layers };
                        if tx.send(loaded).is_err() {
                            return;
                        }
                        ctx.request_repaint();
                    }
                }
            });
        }
        Self {
            kept: HashMap::new(),
            wanted,
            loaded,
        }
    }

    pub fn receive(&mut self, ctx: &egui::Context) {
        if self.kept.len() > MAX_KEPT {
            self.kept.clear();
        }
        for Loaded { key, image, layers } in self.loaded.try_iter() {
            let tint = tint_of(&image);
            let texture = ctx.load_texture(&key, image, egui::TextureOptions::LINEAR);
            self.kept.insert(
                key,
                Some(Cover {
                    texture,
                    tint,
                    layers: layers.map(Arc::new),
                }),
            );
        }
    }

    /// Asks for the image the first time. Returns it once it is here.
    pub fn get(&mut self, url: &str) -> Option<(egui::TextureId, Color32)> {
        if !self.kept.contains_key(url) {
            self.kept.insert(url.into(), None);
            let _ = self.wanted.send(url.into());
        }
        self.kept[url].as_ref().map(|c| (c.texture.id(), c.tint))
    }

    pub fn get_big(&mut self, url: &str) -> Option<(egui::TextureId, Color32)> {
        self.get(&format!("{BIG}{url}"))
    }

    pub fn layers(&self, url: &str) -> Option<Arc<Layers>> {
        self.kept
            .get(&format!("{BIG}{url}"))?
            .as_ref()?
            .layers
            .clone()
    }
}

fn fetch(agent: &ureq::Agent, url: &str, big: bool) -> Option<(ColorImage, Option<Layers>)> {
    if !url.starts_with("https://") {
        return None;
    }
    let mut answer = agent.get(url).call().ok()?;
    let bytes = answer
        .body_mut()
        .with_config()
        .limit(MAX_BYTES)
        .read_to_vec()
        .ok()?;
    decode(&bytes, big)
}

/// The image. Big covers also get layers for the glass theme.
fn decode(bytes: &[u8], big: bool) -> Option<(ColorImage, Option<Layers>)> {
    let mut image = image::load_from_memory(bytes).ok()?;
    if !big && image.width().max(image.height()) > CARD {
        image = image.thumbnail(CARD, CARD);
    }
    let layers = big.then(|| {
        let mut size = 512;
        let mut step = image.resize_exact(size, size, image::imageops::FilterType::Triangle);
        let mut sizes = vec![to_egui(&step.to_rgba8())];
        while size > 1 {
            size /= 2;
            step = step.thumbnail_exact(size, size);
            sizes.push(to_egui(&step.to_rgba8()));
        }
        let blur = image.thumbnail_exact(48, 48).blur(4.0);
        Layers {
            sizes,
            blur: to_egui(&blur.to_rgba8()),
        }
    });
    Some((to_egui(&image.to_rgba8()), layers))
}

fn to_egui(image: &image::RgbaImage) -> ColorImage {
    let size = [image.width() as usize, image.height() as usize];
    ColorImage::from_rgba_unmultiplied(size, image.as_raw())
}

/// Average colour, darkened so white text stays readable.
fn tint_of(image: &ColorImage) -> Color32 {
    let mut sum = [0u64; 3];
    for p in image.pixels() {
        sum[0] += p.r() as u64;
        sum[1] += p.g() as u64;
        sum[2] += p.b() as u64;
    }
    let n = image.pixels().len().max(1) as f32;
    let [r, g, b] = sum.map(|v| v as f32 / n);
    let light = 0.2126 * r + 0.7152 * g + 0.0722 * b;
    // Bright covers are darkened more.
    let part = (MAX_LIGHT / light.max(1.0)).min(0.6);
    let [r, g, b] = [r, g, b].map(|v| (v * part).round() as u8);
    Color32::from_rgb(r, g, b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_only_images() {
        let (_, layers) = decode(include_bytes!("../assets/icon.png"), true).unwrap();
        let layers = layers.unwrap();
        assert_eq!(layers.sizes.len(), 10);
        assert_eq!(layers.sizes[9].resolution(), [1, 1]);
        assert!(decode(b"not an image", false).is_none());
    }

    #[test]
    fn tint_is_darker() {
        let image = ColorImage::filled([4, 4], Color32::from_rgb(200, 100, 0));
        assert_eq!(tint_of(&image), Color32::from_rgb(120, 60, 0));
        let white = ColorImage::filled([4, 4], Color32::WHITE);
        assert_eq!(tint_of(&white), Color32::from_rgb(75, 75, 75));
    }
}
