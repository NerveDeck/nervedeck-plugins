//! A layout drawn for NerveDeck's editor: the same drawing as a device's, answered as PNGs instead
//! of written to USB.

use base64::Engine as _;
use nervedeck_sdk::protocol::device::DeviceEvent;
use nervedeck_sdk::render::{self, FontRef, Look};
use serde_json::{json, Value};

use crate::model::{Deck, Draw};
use crate::spec::MODELS;

/// `preview` event (`{ layout, view }` and the view's images) → `{ images: [{ region, index, png }] }`.
pub fn draw(ev: &DeviceEvent) -> Value {
    let layout = ev.payload["layout"].as_str().unwrap_or("");
    let Some(spec) = MODELS.iter().find(|m| m.layout_id() == layout) else { return json!({ "images": [] }) };
    let b64 = base64::engine::general_purpose::STANDARD;
    let assets: Vec<(String, Vec<u8>)> = ev.assets.iter().filter_map(|a| Some((a.id.clone(), b64.decode(&a.data).ok()?))).collect();
    let mut deck = Deck::new(*spec, Look::dark(), FontRef::try_from_slice(crate::FONT).ok());
    deck.add_assets(&assets);
    let (_, draws) = deck.apply("deck-view", &ev.payload["view"]);
    let images: Vec<Value> = draws
        .into_iter()
        .filter_map(|d| {
            let (region, index, image) = match d {
                Draw::Key { index, image } => ("keys", index, image),
                Draw::Section { index, image } => ("dials", index, image),
                Draw::Screen { .. } => return None,
            };
            Some(json!({ "region": region, "index": index, "png": b64.encode(render::encode_png(&image).ok()?) }))
        })
        .collect();
    json!({ "images": images })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_preview_draws_each_tile_at_the_size_the_device_shows_it() {
        let view = json!({ "rev": 1, "tiles": [
            { "id": "k", "region": "keys", "col": 1, "row": 1, "kind": "key", "title": "Mute" },
            { "id": "d", "region": "dials", "col": 2, "row": 0, "kind": "dial", "title": "Volume" },
        ] });
        let ev = DeviceEvent { device_id: "preview-0".into(), event: "preview".into(), payload: json!({ "layout": MODELS[0].layout_id(), "view": view }), assets: vec![] };
        let out = draw(&ev);
        let images = out["images"].as_array().unwrap();
        let at = |region: &str| images.iter().find(|i| i["region"] == region).map(|i| i["index"].as_u64().unwrap());
        assert_eq!((at("keys"), at("dials")), (Some(5), Some(2)));
    }
}
