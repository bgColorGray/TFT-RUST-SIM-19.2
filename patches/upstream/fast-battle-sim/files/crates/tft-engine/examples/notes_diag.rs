use std::rc::Rc;
use tft_engine::image::Image;
fn main() {
    let path = std::env::args().nth(1).unwrap();
    let sc: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let image = Rc::new(Image::load_default());
    let f = tft_engine::fight_play::setup_own_draws(&image, &sc, 1_000_003);
    let notes = f.w.part::<tft_engine::fight_play::SetupNotes>("setup notes").0.borrow().clone();
    println!("setup notes ({}):", notes.len());
    for n in notes.iter().take(40) { println!("  {n}"); }
    let patches = tft_engine::fight_play::patch_lines(&f.w);
    println!("patches ({}): {:?}", patches.len(), patches.iter().take(10).collect::<Vec<_>>());
    let o = tft_engine::fight_play::play(&image, &sc, 1_000_003);
    println!("outcome: {o}");
}
