//! Draws assets/icon.svg as icon.png and icon.ico: `cargo run --example icon`
use resvg::{tiny_skia, usvg};

fn main() {
    let svg = std::fs::read("assets/icon.svg").unwrap();
    let tree = usvg::Tree::from_data(&svg, &usvg::Options::default()).unwrap();
    let draw = |size: u32| {
        let mut map = tiny_skia::Pixmap::new(size, size).unwrap();
        let scale = size as f32 / tree.size().width();
        resvg::render(&tree, tiny_skia::Transform::from_scale(scale, scale), &mut map.as_mut());
        map
    };
    draw(256).save_png("assets/icon.png").unwrap();
    let mut ico = ico::IconDir::new(ico::ResourceType::Icon);
    for size in [16, 20, 24, 32, 40, 48, 64, 128, 256] {
        let png = draw(size).encode_png().unwrap();
        let image = ico::IconImage::read_png(&png[..]).unwrap();
        ico.add_entry(ico::IconDirEntry::encode(&image).unwrap());
    }
    ico.write(std::fs::File::create("assets/icon.ico").unwrap()).unwrap();
}
