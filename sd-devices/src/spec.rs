//! The devices this plugin knows, one row each. Everything that differs between models is here:
//! the keys, the dials (and the strip over them), the pixel sizes. How a model is spoken to over
//! USB is the device module's job; how a deck is drawn and its input understood is the same for
//! all of them, so a new model is a row below (and its USB ids in `device`), nothing more.

use nervedeck_sdk::protocol::device::{Control, LayoutDecl, Size};

/// Which of the two documented HID protocols a model speaks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wire {
    /// Everything but the Mini family: input reports with a command byte, JPEG images.
    Expanded,
    /// The Mini family: its own reports, BMP images.
    Legacy,
}

/// How an image is turned before it is sent (the vendor's device pages say which).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rotation {
    None,
    Half,
    Cw,
    Ccw,
}

/// What one model has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Spec {
    /// What the user sees in Devices: the model's name.
    pub model: &'static str,
    /// The name of its layout in NerveDeck.
    pub layout_name: &'static str,
    /// USB product ids (vendor `0fd9`).
    pub products: &'static [u16],
    pub wire: Wire,
    /// Applied to every key and strip image.
    pub rotation: Rotation,
    /// Keys across and down.
    pub key_cols: usize,
    pub key_rows: usize,
    /// Touch sensors beside the keys: they report as extra keys and take no picture.
    pub sensors: usize,
    /// Dials, each with a section of the display strip above it. 0 = none.
    pub dials: usize,
    /// A key's image is this many px square.
    pub key_px: u32,
    /// One strip section's image.
    pub section_px: (u32, u32),
    /// The whole screen the keys and the strip are on, where the plugin knows where they sit on it
    /// (it can then draw a background under them). 0 = each key and section is drawn on its own.
    pub screen_px: (u32, u32),
}

const KEYS_ONLY: Spec = Spec { model: "", layout_name: "", products: &[], wire: Wire::Expanded, rotation: Rotation::Half, key_cols: 0, key_rows: 0, sensors: 0, dials: 0, key_px: 0, section_px: (0, 0), screen_px: (0, 0) };

/// Every model the vendor's HID documentation covers (docs.elgato.com/streamdeck/hid). Add a row to
/// support another.
pub const MODELS: &[Spec] = &[
    Spec { model: "Stream Deck +", layout_name: "StreamDeckPlus", products: &[0x0084], rotation: Rotation::None, key_cols: 4, key_rows: 2, dials: 4, key_px: 120, section_px: (200, 100), screen_px: (800, 480), ..KEYS_ONLY },
    Spec { model: "Stream Deck + XL", layout_name: "StreamDeckPlusXL", products: &[0x00C6], rotation: Rotation::Ccw, key_cols: 9, key_rows: 4, dials: 6, key_px: 112, section_px: (200, 100), ..KEYS_ONLY },
    Spec { model: "Stream Deck", layout_name: "StreamDeckClassic", products: &[0x006D, 0x0080, 0x00A5, 0x00B9], key_cols: 5, key_rows: 3, key_px: 72, ..KEYS_ONLY },
    Spec { model: "Stream Deck XL", layout_name: "StreamDeckXL", products: &[0x006C, 0x008F, 0x00BA], key_cols: 8, key_rows: 4, key_px: 96, ..KEYS_ONLY },
    Spec { model: "Stream Deck Neo", layout_name: "StreamDeckNeo", products: &[0x009A], key_cols: 4, key_rows: 2, sensors: 2, key_px: 96, ..KEYS_ONLY },
    Spec { model: "Stream Deck Mini", layout_name: "StreamDeckMini", products: &[0x0063, 0x0090, 0x00B3, 0x00B8], wire: Wire::Legacy, rotation: Rotation::Cw, key_cols: 3, key_rows: 2, key_px: 80, ..KEYS_ONLY },
];

/// A rectangle on the screen in px: x, y, width, height.
pub type Rect = (u32, u32, u32, u32);

impl Spec {
    /// The strip: the area under the dials' display, along the screen's bottom (None: no strip).
    pub fn strip_rect(&self) -> Option<Rect> {
        if self.dials == 0 || self.screen_px.0 == 0 {
            return None;
        }
        Some((0, self.screen_px.1 - self.section_px.1, self.section_px.0 * self.dials as u32, self.section_px.1))
    }

    /// Where strip section `i` is on the screen.
    pub fn section_rect(&self, i: usize) -> Option<Rect> {
        let (_, y, _, h) = self.strip_rect()?;
        Some((self.section_px.0 * i as u32, y, self.section_px.0, h))
    }

    /// Where key `i` (row-major) is on the screen. NOT in the vendor's public documentation: the
    /// keys are assumed to run flush across the screen with the same gap between them, the rows
    /// 30 px apart and centred above the strip. A background under the keys is cut at these
    /// places, so verify them on a real device.
    pub fn key_rect(&self, i: usize) -> Option<Rect> {
        if self.screen_px.0 == 0 {
            return None;
        }
        let (cols, rows, k) = (self.key_cols as u32, self.key_rows as u32, self.key_px);
        let above = self.screen_px.1 - self.strip_rect().map_or(0, |r| r.3);
        let block = rows * k + rows.saturating_sub(1) * 30;
        let top = above.saturating_sub(block) / 2;
        let (c, r) = (i as u32 % cols, i as u32 / cols);
        let x = if cols > 1 { c * (self.screen_px.0 - k) / (cols - 1) } else { 0 };
        Some((x, top + r * (k + 30), k, k))
    }

    pub fn keys(&self) -> usize {
        self.key_cols * self.key_rows
    }

    /// The layout's id: what the device has (`keys4x2-dials4`, `keys5x3`). Profiles are stored under it.
    pub fn layout_id(&self) -> String {
        let mut id = format!("keys{}x{}", self.key_cols, self.key_rows);
        if self.sensors > 0 {
            id += &format!("-sensors{}", self.sensors);
        }
        if self.dials > 0 {
            id += &format!("-dials{}", self.dials);
        }
        id
    }

    /// Rows the layout has: the keys, then one for the sensors and one for the dials.
    pub fn grid_rows(&self) -> usize {
        self.key_rows + usize::from(self.sensors > 0) + usize::from(self.dials > 0)
    }

    /// The layout as the manifest declares it: the keys, the Neo's sensors (keys too, with no
    /// picture), then the strip and its dials. Where the sensors and the Plus XL's dials sit across
    /// the device is not in the vendor's documentation: their rows are centred.
    pub fn layout(&self) -> LayoutDecl {
        let mut matrix = vec![vec![Control::Key; self.key_cols]; self.key_rows];
        if self.sensors > 0 {
            matrix.push(vec![Control::Key; self.sensors]);
        }
        if self.dials > 0 {
            matrix.push(vec![Control::Strip; self.dials]);
            matrix.push(vec![Control::Dial; self.dials]);
        }
        let screen = (self.screen_px.0 > 0).then(|| Size { w: self.screen_px.0, h: self.screen_px.1 });
        let strip = self.strip_rect().map(|r| Size { w: r.2, h: r.3 });
        LayoutDecl { id: self.layout_id(), label: self.layout_name.to_owned(), matrix, screen, strip }
    }
}

/// The layouts of every model, once each (models can share one).
pub fn layouts() -> Vec<LayoutDecl> {
    let mut out: Vec<LayoutDecl> = Vec::new();
    for m in MODELS {
        let l = m.layout();
        if !out.iter().any(|x| x.id == l.id) {
            out.push(l);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_strip_and_the_keys_are_placed_on_the_screen_and_the_layout_declares_its_sizes() {
        let m = &MODELS[0];
        assert_eq!(m.strip_rect(), Some((0, 380, 800, 100)));
        assert_eq!(m.section_rect(2), Some((400, 380, 200, 100)));
        let k0 = m.key_rect(0).unwrap();
        let k3 = m.key_rect(3).unwrap();
        assert_eq!((k0.0, k0.2, k0.3), (0, 120, 120), "the first key is flush left");
        assert_eq!(k3.0 + k3.2, 800, "the last is flush right");
        assert!(m.key_rect(7).unwrap().1 + 120 <= 380, "above the strip");
        let l = m.layout();
        assert_eq!((l.screen.unwrap().w, l.screen.unwrap().h), (800, 480));
        assert_eq!((l.strip.unwrap().w, l.strip.unwrap().h), (800, 100));
        let own = Spec { key_cols: 3, key_rows: 2, key_px: 72, ..KEYS_ONLY };
        assert!(own.key_rect(0).is_none() && own.strip_rect().is_none() && own.layout().screen.is_none());
    }

    #[test]
    fn every_documented_model_has_its_layout() {
        let table: Vec<(String, &str, usize, usize, u32)> = MODELS.iter().map(|m| (m.layout_id(), m.layout_name, m.keys(), m.dials, m.key_px)).collect();
        let want = [
            ("keys4x2-dials4", "StreamDeckPlus", 8, 4, 120),
            ("keys9x4-dials6", "StreamDeckPlusXL", 36, 6, 112),
            ("keys5x3", "StreamDeckClassic", 15, 0, 72),
            ("keys8x4", "StreamDeckXL", 32, 0, 96),
            ("keys4x2-sensors2", "StreamDeckNeo", 8, 0, 96),
            ("keys3x2", "StreamDeckMini", 6, 0, 80),
        ];
        assert_eq!(table, want.map(|(a, b, c, d, e)| (a.to_owned(), b, c, d, e)));
        for m in MODELS {
            let l = m.layout();
            assert_eq!(l.label, m.layout_name);
            let count = |c| nervedeck_sdk::protocol::device::places(&l.matrix, c).len();
            assert_eq!((count(Control::Key), count(Control::Dial), count(Control::Strip)), (m.keys() + m.sensors, m.dials, m.dials), "{}", m.model);
        }
        let ids: Vec<u16> = MODELS.iter().flat_map(|m| m.products.iter().copied()).collect();
        assert_eq!(ids.len(), ids.iter().collect::<std::collections::HashSet<_>>().len(), "one model per product id");
    }

    #[test]
    fn models_with_the_same_layout_share_it_and_ids_are_unique() {
        assert!(layouts().len() <= MODELS.len());
        let ids: Vec<_> = layouts().iter().map(|l| l.id.clone()).collect();
        let mut sorted = ids.clone();
        sorted.sort();
        sorted.dedup();
        assert_eq!(ids.len(), sorted.len());
    }
}
