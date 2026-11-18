//! Golden-image tests for the renderer. Each case renders a document over a
//! synthetic source and compares against `tests/golden/<name>.png`.
//! Regenerate with `BLITZER_UPDATE_GOLDEN=1 cargo test -p blitzer-annotate`.

use blitzer_annotate::*;
use std::path::PathBuf;
use tiny_skia::Pixmap;

// Bold, because every text path in the fixtures asks for weight 700: with only
// the regular face loaded, the query falls back to it and the goldens (which
// were rendered bold) no longer match.
const FONT: &str = "/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf";
const FONT_ARCH: &str = "/usr/share/fonts/TTF/DejaVuSans-Bold.ttf";

/// Pins the font text rendering uses. An explicit `BLITZER_FONT_FILE` wins
/// over the well-known paths. Without a font the text test skips locally but
/// fails under CI, where a skip would pass without proving anything.
fn setup_font() -> bool {
    let explicit = std::env::var_os("BLITZER_FONT_FILE").map(PathBuf::from);
    for f in explicit.into_iter().chain([FONT, FONT_ARCH].map(PathBuf::from)) {
        if f.exists() {
            std::env::set_var("BLITZER_FONT_FILE", &f);
            return true;
        }
    }
    if std::env::var_os("CI").is_some() {
        panic!("DejaVuSans-Bold not found (set BLITZER_FONT_FILE); refusing to skip text goldens under CI");
    }
    false
}

/// 320×200 source: gradient plus a grid, deterministic.
fn source() -> Pixmap {
    let mut pm = Pixmap::new(320, 200).unwrap();
    let d = pm.data_mut();
    for y in 0..200u32 {
        for x in 0..320u32 {
            let i = ((y * 320 + x) * 4) as usize;
            let grid = x % 40 == 0 || y % 40 == 0;
            let (r, g, b) = if grid { (40, 40, 60) } else { ((x * 255 / 320) as u8, (y * 255 / 200) as u8, 180) };
            d[i] = r;
            d[i + 1] = g;
            d[i + 2] = b;
            d[i + 3] = 255;
        }
    }
    pm
}

fn golden_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/golden")
}

fn check(name: &str, doc: &Document, opts: &RenderOptions) {
    let src = source();
    let pm = render(doc, &src, opts).expect("render");
    let encoded = pm.encode_png().expect("encode");
    let actual = Pixmap::decode_png(&encoded).expect("decode");
    let golden = golden_dir().join(format!("{name}.png"));
    if std::env::var_os("BLITZER_UPDATE_GOLDEN").is_some() || !golden.exists() {
        std::fs::create_dir_all(golden_dir()).unwrap();
        std::fs::write(&golden, &encoded).unwrap();
        if std::env::var_os("BLITZER_UPDATE_GOLDEN").is_none() {
            panic!("golden {} was missing and has been created; re-run", golden.display());
        }
        return;
    }
    let expected = Pixmap::load_png(&golden).expect("load golden");
    if expected.width() != actual.width() || expected.height() != actual.height() || expected.data() != actual.data() {
        let dir = golden_dir().join("actual");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(format!("{name}.png")), &encoded).unwrap();
        let diff = expected.data().iter().zip(actual.data()).filter(|(a, b)| a != b).count();
        panic!("golden mismatch for {name}: {}x{} vs {}x{}, {diff} differing bytes; actual written to {}", expected.width(), expected.height(), actual.width(), actual.height(), dir.display());
    }
}

fn base_doc() -> Document {
    Document::new("source.png", 320, 200)
}

#[test]
fn shapes() {
    let mut d = base_doc();
    d.push(Shape::Rect { rect: RectF::new(20.0, 20.0, 100.0, 60.0), stroke: Stroke::new(Color::rgb(255, 85, 85), 4.0), fill: None, radius: 8.0 });
    d.push(Shape::Ellipse { rect: RectF::new(140.0, 20.0, 80.0, 60.0), stroke: Stroke::new(Color::rgb(80, 250, 123), 3.0), fill: Some(Color::rgba(80, 250, 123, 60)) });
    d.push(Shape::Line { from: [20.0, 120.0], to: [120.0, 180.0], stroke: Stroke::new(Color::WHITE, 2.0) });
    d.push(Shape::Arrow { from: [140.0, 180.0], to: [300.0, 110.0], stroke: Stroke::new(Color::rgb(255, 85, 85), 6.0), head: ArrowHead::Filled, head_size: 1.0 });
    d.push(Shape::Arrow { from: [240.0, 30.0], to: [300.0, 60.0], stroke: Stroke::new(Color::BLACK, 3.0), head: ArrowHead::Open, head_size: 1.0 });
    d.push(Shape::Freehand { points: vec![[30.0, 100.0], [50.0, 90.0], [70.0, 105.0], [90.0, 95.0]], stroke: Stroke::new(Color::rgb(0, 0, 0), 5.0) });
    d.push(Shape::Highlighter { points: vec![[150.0, 150.0], [260.0, 150.0]], color: Color::rgba(241, 250, 140, 0x90), width: 24.0 });
    check("shapes", &d, &RenderOptions::default());
}

#[test]
fn redaction_effects() {
    let mut d = base_doc();
    d.push(Shape::Blur { rect: RectF::new(10.0, 10.0, 120.0, 80.0), radius: 10 });
    d.push(Shape::Pixelate { rect: RectF::new(160.0, 10.0, 140.0, 80.0), block: 12 });
    d.push(Shape::FillRemove { rect: RectF::new(60.0, 120.0, 100.0, 40.0), sample: SampleMode::Edges, color: None });
    d.push(Shape::FillRemove { rect: RectF::new(200.0, 120.0, 60.0, 40.0), sample: SampleMode::Color, color: Some(Color::rgb(255, 0, 255)) });
    d.push(Shape::Spotlight { rect: RectF::new(100.0, 60.0, 120.0, 80.0), dim: Color::rgba(0, 0, 0, 120), radius: 12.0 });
    check("redaction_effects", &d, &RenderOptions::default());
}

#[test]
fn magnifier_lenses() {
    let mut d = base_doc();
    let mut square = Layer::new(Shape::Magnify { rect: RectF::new(20.0, 20.0, 120.0, 90.0), lens: LensShape::Square, zoom: 2.0, border: Stroke::new(Color::WHITE, 4.0) });
    square.shadow = Some(Shadow { blur: 8, offset: [2.0, 4.0], color: Color::rgba(0, 0, 0, 0xa0) });
    d.push_layer(square);
    let mut circle = Layer::new(Shape::Magnify { rect: RectF::new(180.0, 60.0, 110.0, 110.0), lens: LensShape::Circle, zoom: 3.0, border: Stroke::new(Color::rgb(255, 85, 85), 3.0) });
    circle.shadow = Some(Shadow { blur: 12, offset: [0.0, 6.0], color: Color::rgba(0, 0, 0, 0x99) });
    d.push_layer(circle);
    check("magnifier_lenses", &d, &RenderOptions::default());
}

#[test]
fn canvas_crop_padding_shadow() {
    let mut d = base_doc();
    d.canvas.crop = Some(RectF::new(40.0, 30.0, 200.0, 120.0));
    d.canvas.padding = 24.0;
    d.canvas.radius = 12.0;
    d.canvas.background = Some(Color::rgb(30, 30, 46));
    d.canvas.shadow = Some(Shadow { blur: 16, offset: [0.0, 6.0], color: Color::rgba(0, 0, 0, 150) });
    d.canvas.border = Border { width: 2.0, color: Color::rgb(137, 180, 250) };
    d.push(Shape::Rect { rect: RectF::new(60.0, 50.0, 40.0, 40.0), stroke: Stroke::new(Color::WHITE, 3.0), fill: None, radius: 0.0 });
    check("canvas_crop_padding_shadow", &d, &RenderOptions::default());
    assert_eq!(d.output_size(), (248, 168));
}

#[test]
fn text_steps_callout() {
    if !setup_font() {
        eprintln!("skipping: DejaVuSans-Bold not available");
        return;
    }
    let mut d = base_doc();
    d.push(Shape::Text { at: [20.0, 20.0], text: "Geblitzt.\nZeile 2".into(), font: Font { size: 24.0, weight: 700, ..Default::default() }, color: Color::WHITE, text_box: Some(TextBox::default()) });
    d.push(Shape::Step { at: [260.0, 40.0], n: 1, size: 40.0, fill: Color::rgb(255, 85, 85), text: Color::WHITE });
    d.push(Shape::Step { at: [260.0, 90.0], n: 12, size: 40.0, fill: Color::rgb(80, 250, 123), text: Color::BLACK });
    d.push(Shape::Callout {
        rect: RectF::new(30.0, 110.0, 140.0, 50.0),
        tail: [200.0, 190.0],
        text: "Hier".into(),
        font: Font { size: 20.0, ..Default::default() },
        color: Color::WHITE,
        fill: Color::rgb(255, 85, 85),
        stroke: Stroke::new(Color::WHITE, 2.0),
        style: BubbleStyle::Speech,
    });
    check("text_steps_callout", &d, &RenderOptions::default());
}

#[test]
fn callout_styles() {
    if !setup_font() {
        eprintln!("skipping: DejaVuSans-Bold not available");
        return;
    }
    let mut d = Document::new("source.png", 320, 200);
    let font = Font { size: 12.0, ..Default::default() };
    let red = Color::rgb(255, 85, 85);
    for (i, style) in BubbleStyle::ALL.into_iter().enumerate() {
        let (col, row) = ((i % 3) as f32, (i / 3) as f32);
        let (w, h) = bubble_size(style, &font, "Hallo");
        let (cx, cy) = (55.0 + col * 105.0, 32.0 + row * 100.0);
        let stroke = Stroke::new(Color::WHITE, if i % 2 == 0 { 2.0 } else { 0.0 });
        let shape = Shape::Callout {
            rect: RectF::new(cx - w / 2.0, cy - h / 2.0, w, h),
            tail: [cx - 24.0, cy + 58.0],
            text: "Hallo".into(),
            font: font.clone(),
            color: Color::WHITE,
            fill: red,
            stroke,
            style,
        };
        let mut layer = Layer::new(shape);
        layer.shadow = (i == 0).then_some(Shadow { blur: 6, offset: [0.0, 3.0], color: Color::rgba(0, 0, 0, 0x88) });
        d.push_layer(layer);
    }
    check("callout_styles", &d, &RenderOptions::default());
}

fn styled(shape: Shape, outline: Option<Outline>, shadow: Option<Shadow>) -> Layer {
    Layer { outline, shadow, ..Layer::new(shape) }
}

#[test]
fn layer_styles() {
    let mut d = base_doc();
    let white = Some(Outline { color: Color::WHITE, width: 3.0 });
    let soft = Some(Shadow { blur: 8, offset: [3.0, 4.0], color: Color::rgba(0, 0, 0, 160) });
    d.push_layer(styled(
        Shape::Arrow { from: [30.0, 170.0], to: [150.0, 60.0], stroke: Stroke::new(Color::rgb(255, 85, 85), 6.0), head: ArrowHead::Filled, head_size: 1.6 },
        white.clone(),
        soft.clone(),
    ));
    d.push_layer(styled(Shape::Rect { rect: RectF::new(180.0, 30.0, 110.0, 60.0), stroke: Stroke::new(Color::rgb(80, 250, 123), 4.0), fill: None, radius: 10.0 }, white, None));
    d.push_layer(styled(
        Shape::Ellipse { rect: RectF::new(190.0, 120.0, 90.0, 50.0), stroke: Stroke { dash: vec![10.0, 6.0], ..Stroke::new(Color::rgb(241, 250, 140), 4.0) }, fill: Some(Color::rgba(0, 0, 0, 90)) },
        None,
        soft,
    ));
    check("layer_styles", &d, &RenderOptions::default());
}

#[test]
fn text_styles() {
    if !setup_font() {
        eprintln!("skipping: DejaVuSans-Bold not available");
        return;
    }
    let mut d = base_doc();
    let font = Font { size: 30.0, weight: 700, ..Default::default() };
    let outline = Some(Outline { color: Color::BLACK, width: 2.5 });
    let shadow = Some(Shadow { blur: 6, offset: [2.0, 3.0], color: Color::rgba(0, 0, 0, 200) });
    d.push_layer(styled(Shape::Text { at: [20.0, 30.0], text: "Outline".into(), font: font.clone(), color: Color::rgb(241, 250, 140), text_box: None }, outline, shadow.clone()));
    d.push_layer(styled(Shape::Text { at: [20.0, 110.0], text: "Box + shadow".into(), font, color: Color::WHITE, text_box: Some(TextBox::default()) }, None, shadow.clone()));
    d.push_layer(styled(Shape::Step { at: [280.0, 60.0], n: 3, size: 44.0, fill: Color::rgb(255, 85, 85), text: Color::WHITE }, Some(Outline::default()), shadow));
    check("text_styles", &d, &RenderOptions::default());
}

#[test]
fn unknown_layer_is_skipped_not_fatal() {
    let json = r##"{"blitz":1,"source":{"path":"s.png","width":320,"height":200},
      "layers":[{"id":"l1","kind":"hologram"},{"id":"l2","kind":"rect","rect":{"x":10,"y":10,"w":50,"h":50},"stroke":{"color":"#ffffff","width":2}}]}"##;
    let d: Document = serde_json::from_str(json).unwrap();
    let pm = render(&d, &source(), &RenderOptions::default()).unwrap();
    assert_eq!((pm.width(), pm.height()), (320, 200));
}

#[test]
fn up_to_preview_stops_early() {
    let mut d = base_doc();
    d.push(Shape::FillRemove { rect: RectF::new(0.0, 0.0, 320.0, 200.0), sample: SampleMode::Color, color: Some(Color::rgb(1, 2, 3)) });
    let l2 = d.push(Shape::FillRemove { rect: RectF::new(0.0, 0.0, 320.0, 200.0), sample: SampleMode::Color, color: Some(Color::rgb(9, 9, 9)) });
    let a = render(&d, &source(), &RenderOptions { up_to: Some("l1".into()), ..Default::default() }).unwrap();
    assert_eq!(&a.data()[..3], &[1, 2, 3]);
    let b = render(&d, &source(), &RenderOptions { up_to: Some(l2), ..Default::default() }).unwrap();
    assert_eq!(&b.data()[..3], &[9, 9, 9]);
}

#[test]
fn blitz_roundtrip_with_hash() {
    let dir = tempfile::tempdir().unwrap();
    let png = dir.path().join("shot.png");
    source().save_png(&png).unwrap();
    let mut d = Document::for_image(&png).unwrap();
    assert_eq!((d.source.width, d.source.height), (320, 200));
    d.push(Shape::Step { at: [10.0, 10.0], n: 1, size: 20.0, fill: Color::BLACK, text: Color::WHITE });
    let blitz = png.with_extension("blitz");
    d.save(&blitz).unwrap();
    let d2 = Document::load(&blitz).unwrap();
    assert_eq!(d, d2);
    assert_eq!(d2.source_matches(&blitz), Some(true));
    let out = dir.path().join("out.png");
    render_to_png(&d2, &blitz, &out).unwrap();
    assert!(Pixmap::load_png(&out).is_ok());
}
