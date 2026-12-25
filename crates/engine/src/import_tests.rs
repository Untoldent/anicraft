//! Import to Stage of a bitmap onto the active layer at the playhead (the picker's
//! `layer: active`): refused inside a motion tween, with nothing changed and no undo step.

use super::*;
use serde_json::json;

fn run(s: &mut Session, id: &str, p: Value) -> Value {
    match s.execute(id, &p) {
        Ok(v) => v,
        Err(e) => panic!("{id} {p}: {e}"),
    }
}

/// A 20 × 20 square on the active layer, selected, turned into a motion tween that moves its
/// brightness from frame 0 to frame 10.
fn tweened() -> Session {
    let mut s = Session::default();
    run(&mut s, "draw.rect", json!({"x": 0, "y": 0, "w": 20, "h": 20, "fill": "#336699", "stroke": null}));
    run(&mut s, "edit.select_all", json!({}));
    run(&mut s, "timeline.create_motion_tween", json!({}));
    run(&mut s, "motion.set_key", json!({"property": "brightness", "frame": 10, "value": 60}));
    s
}

fn png(tag: &str) -> std::path::PathBuf {
    let path = std::env::temp_dir().join(format!("anicraft-import-{tag}-{}.png", std::process::id()));
    std::fs::write(&path, anicraft_render::encode_png(4, 2, &[255u8; 4 * 2 * 4]).unwrap()).unwrap();
    path
}

#[test]
fn a_bitmap_is_refused_inside_a_motion_tween_and_leaves_no_trace() {
    let path = png("refused");
    let mut s = tweened();
    s.set_frame(5);
    let before = s.doc.clone();
    let history = s.history_len();
    let err = s.execute("file.import", &json!({"path": path, "layer": "active"})).unwrap_err();
    assert!(matches!(err, EngineError::State(ref m) if m.contains("motion tween")), "{err}");
    assert_eq!(s.doc, before, "no bitmap, element or key was added");
    assert_eq!(s.history_len(), history, "a refused import is not an undo step");
    // The step on the stack is still the tween's last key, which undo takes back exactly.
    run(&mut s, "edit.undo", json!({}));
    assert_ne!(s.doc, before, "undo takes back the key set before the refused import");
    std::fs::remove_file(path).unwrap();
}

#[test]
fn a_bitmap_still_imports_to_a_new_layer_inside_a_motion_tween() {
    let path = png("new-layer");
    let mut s = tweened();
    s.set_frame(5);
    let layers = s.timeline().layers.len();
    run(&mut s, "file.import", json!({"path": path, "layer": "new"}));
    assert_eq!(s.timeline().layers.len(), layers + 1, "the refusal is for the active layer only");
    std::fs::remove_file(path).unwrap();
}

#[test]
fn a_bitmap_imports_onto_the_active_layer_outside_the_tween_and_undoes_in_one_step() {
    let path = png("outside");
    let mut s = tweened();
    s.set_frame(5);
    let layer = s.layer;
    // The tween is one second long (the stage's fps, 24 here), not the 10 frames of its last key,
    // so the first frame outside it is the keyframe's end.
    let tween_end = s.active_layer().and_then(|l| l.keyframe_at(0)).map_or(0, |k| k.end());
    s.set_frame(tween_end);
    assert!(s.active_layer().and_then(|l| l.keyframe_at(s.frame)).is_none(), "the playhead is past the tween");
    let before = s.doc.clone();
    let history = s.history_len();
    run(&mut s, "file.import", json!({"path": path, "layer": "active"}));
    assert_eq!(s.layer, layer);
    assert_eq!(s.history_len(), history + 1, "one undo step for the import");
    run(&mut s, "edit.undo", json!({}));
    assert_eq!(s.doc, before);
    std::fs::remove_file(path).unwrap();
}
