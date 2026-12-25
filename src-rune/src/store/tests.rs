use super::shape_key;
use serde_json::json;

#[test]
fn shape_key_ignores_hot_cues_and_beatgrids() {
    let add = json!({ "id": "a", "ops": [{ "type": "add", "crate": 1, "asset": 7 }] });
    let cue = json!({ "id": "b", "ops": [{ "type": "setCue", "asset": 7, "slot": 0, "value": { "ms": 100, "color": 0, "name": "" }, "was": null }] });
    let grid = json!({ "id": "c", "ops": [{ "type": "setGrid", "asset": 7, "value": [], "was": [] }] });
    let tag = json!({ "id": "d", "ops": [{ "type": "setTag", "asset": 7, "field": "genre", "value": "House", "was": "" }] });
    let only_add = shape_key(&[add.clone()]);
    assert_eq!(shape_key(&[add.clone(), cue.clone(), grid.clone()]), only_add);
    assert_eq!(shape_key(&[cue.clone(), add.clone()]), only_add);
    assert_ne!(shape_key(&[add.clone(), tag.clone()]), only_add);
    assert_ne!(shape_key(&[]), only_add);
    // the same op with another value is another shape
    let add2 = json!({ "id": "a", "ops": [{ "type": "add", "crate": 1, "asset": 8 }] });
    assert_ne!(shape_key(&[add2]), only_add);
}
