use anyhow::{Context, Result, bail};
use image::codecs::gif::{GifEncoder, Repeat};
use image::codecs::jpeg::JpegEncoder;
use image::{Delay, Frame, ImageFormat, Rgb, RgbImage, Rgba, RgbaImage};
use rand::rngs::StdRng;
use rand::{RngExt, SeedableRng};
use std::fs;
use std::io::{Cursor, Write};
use std::path::{Path, PathBuf};

const SEED: u64 = 0x5158_2026;
const WORDS: &[&str] = &[
    "frame", "packet", "symbol", "block", "sender", "receiver", "camera", "screen", "terminal", "module", "decode",
    "encode", "payload", "bundle", "repair", "source", "channel", "throughput", "latency", "checksum", "version",
    "capacity", "fountain", "stream", "buffer", "transfer", "pixel", "contrast", "focus", "timeout",
];

struct Gen {
    root: PathBuf,
    rng: StdRng,
    index: Vec<(String, String)>,
}

impl Gen {
    fn put(&mut self, rel: &str, purpose: &str, data: impl AsRef<[u8]>) -> Result<()> {
        let path = self.root.join(rel);
        fs::create_dir_all(path.parent().unwrap())?;
        fs::write(&path, data).with_context(|| format!("cannot write {}", path.display()))?;
        self.index.push((rel.to_string(), purpose.to_string()));
        Ok(())
    }

    fn sentence(&mut self, words: usize) -> String {
        let mut out = String::new();
        for i in 0..words {
            let word = WORDS[self.rng.random_range(0..WORDS.len())];
            if i == 0 {
                out.push_str(&word[..1].to_uppercase());
                out.push_str(&word[1..]);
            } else {
                out.push(' ');
                out.push_str(word);
            }
        }
        out.push('.');
        out
    }

    fn paragraph(&mut self, sentences: usize) -> String {
        (0..sentences)
            .map(|_| {
                let n = self.rng.random_range(6..14);
                self.sentence(n)
            })
            .collect::<Vec<_>>()
            .join(" ")
    }

    fn random_bytes(&mut self, len: usize) -> Vec<u8> {
        let mut data = vec![0u8; len];
        self.rng.fill(&mut data[..]);
        data
    }
}

fn png_bytes(image: &RgbaImage) -> Result<Vec<u8>> {
    let mut out = Cursor::new(Vec::new());
    image.write_to(&mut out, ImageFormat::Png)?;
    Ok(out.into_inner())
}

fn logo() -> RgbaImage {
    RgbaImage::from_fn(256, 256, |x, y| {
        let (dx, dy) = (x as f32 - 127.5, y as f32 - 127.5);
        let r = (dx * dx + dy * dy).sqrt();
        let corner = |cx: f32, cy: f32| {
            let d = (x as f32 - cx).abs().max((y as f32 - cy).abs());
            d < 26.0 && !(10.0..18.0).contains(&d)
        };
        if corner(60.0, 60.0) || corner(196.0, 60.0) || corner(60.0, 196.0) {
            Rgba([24, 28, 44, 255])
        } else if r < 34.0 {
            Rgba([236, 92, 58, 255])
        } else if dx.abs().max(dy.abs()) < 120.0 {
            let t = (x + y) as f32 / 512.0;
            Rgba([(238.0 - 30.0 * t) as u8, (240.0 - 20.0 * t) as u8, (246.0 - 6.0 * t) as u8, 255])
        } else {
            Rgba([0, 0, 0, 0])
        }
    })
}

fn photo(rng: &mut StdRng) -> Result<Vec<u8>> {
    let (w, h) = (800u32, 600u32);
    let mut image = RgbImage::new(w, h);
    for y in 0..h {
        for x in 0..w {
            let (fx, fy) = (x as f32 / w as f32, y as f32 / h as f32);
            let far = 0.52 + 0.06 * (fx * 9.0).sin() + 0.03 * (fx * 23.0 + 1.0).sin();
            let near = 0.70 + 0.08 * (fx * 5.0 + 2.0).sin() + 0.02 * (fx * 31.0).sin();
            let sun = ((fx - 0.72).powi(2) + (fy - 0.22).powi(2)).sqrt();
            let mut c = if fy > near {
                [34.0 + 40.0 * (fy - near), 78.0 + 60.0 * (fy - near), 46.0]
            } else if fy > far {
                [70.0, 104.0 + 30.0 * (fy - far), 120.0]
            } else {
                [120.0 + 110.0 * fy, 170.0 + 60.0 * fy, 235.0 - 30.0 * fy]
            };
            if sun < 0.07 {
                c = [255.0, 236.0, 170.0];
            } else if sun < 0.2 && fy < far {
                let glow = 1.0 - (sun - 0.07) / 0.13;
                c = [c[0] + 90.0 * glow, c[1] + 50.0 * glow, c[2]];
            }
            let grain = rng.random_range(-9.0..9.0f32);
            image.put_pixel(x, y, Rgb(c.map(|v| (v + grain).clamp(0.0, 255.0) as u8)));
        }
    }
    let mut out = Vec::new();
    JpegEncoder::new_with_quality(&mut out, 85).encode_image(&image)?;
    Ok(out)
}

fn spinner() -> Result<Vec<u8>> {
    let mut out = Vec::new();
    {
        let mut encoder = GifEncoder::new_with_speed(&mut out, 10);
        encoder.set_repeat(Repeat::Infinite)?;
        let steps = 12;
        for step in 0..steps {
            let frame = RgbaImage::from_fn(64, 64, |x, y| {
                let mut pixel = Rgba([250, 250, 252, 255]);
                for dot in 0..steps {
                    let angle = dot as f32 / steps as f32 * std::f32::consts::TAU;
                    let (cx, cy) = (31.5 + 22.0 * angle.cos(), 31.5 + 22.0 * angle.sin());
                    if (x as f32 - cx).powi(2) + (y as f32 - cy).powi(2) < 16.0 {
                        let age = (step + steps - dot) % steps;
                        let shade = (40 + age * 17).min(230) as u8;
                        pixel = Rgba([shade, shade, (shade as u32 + 20).min(255) as u8, 255]);
                    }
                }
                pixel
            });
            encoder.encode_frame(Frame::from_parts(frame, 0, 0, Delay::from_numer_denom_ms(80, 1)))?;
        }
    }
    Ok(out)
}

const DIAGRAM_SVG: &str = r##"<?xml version="1.0" encoding="UTF-8"?>
<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 760 220" font-family="Helvetica, Arial, sans-serif" font-size="14">
  <title>qrx data flow</title>
  <defs>
    <marker id="arrow" viewBox="0 0 10 10" refX="9" refY="5" markerWidth="7" markerHeight="7" orient="auto">
      <path d="M0 0 L10 5 L0 10 z" fill="#445"/>
    </marker>
  </defs>
  <g fill="#f4f6fb" stroke="#445" stroke-width="1.5">
    <rect x="20" y="70" width="130" height="70" rx="8"/>
    <rect x="200" y="70" width="130" height="70" rx="8"/>
    <rect x="430" y="70" width="130" height="70" rx="8"/>
    <rect x="610" y="70" width="130" height="70" rx="8"/>
  </g>
  <g fill="#223" text-anchor="middle">
    <text x="85" y="100">files, folders</text>
    <text x="85" y="120">tar + zstd</text>
    <text x="265" y="100">RaptorQ packets</text>
    <text x="265" y="120">QR frames</text>
    <text x="495" y="100">camera</text>
    <text x="495" y="120">QR decode</text>
    <text x="675" y="100">reassemble</text>
    <text x="675" y="120">verify, unpack</text>
    <text x="380" y="60" font-size="12" fill="#667">screen to camera, no network</text>
  </g>
  <g stroke="#445" stroke-width="1.5" marker-end="url(#arrow)">
    <line x1="150" y1="105" x2="198" y2="105"/>
    <line x1="330" y1="105" x2="428" y2="105" stroke-dasharray="6 4"/>
    <line x1="560" y1="105" x2="608" y2="105"/>
  </g>
</svg>
"##;

fn pdf(title: &str, pages: &[Vec<String>]) -> Vec<u8> {
    fn escape(text: &str) -> String {
        text.replace('\\', "\\\\").replace('(', "\\(").replace(')', "\\)")
    }
    let page_count = pages.len();
    let mut objects: Vec<String> = Vec::new();
    objects.push("<< /Type /Catalog /Pages 2 0 R >>".to_string());
    let kids: Vec<String> = (0..page_count).map(|i| format!("{} 0 R", 5 + 2 * i)).collect();
    objects.push(format!("<< /Type /Pages /Kids [{}] /Count {page_count} >>", kids.join(" ")));
    objects.push("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".to_string());
    objects.push(format!("<< /Title ({}) /Producer (qrx gen-samples) >>", escape(title)));
    for (i, lines) in pages.iter().enumerate() {
        let mut stream = String::from("BT\n/F1 11 Tf\n14 TL\n72 760 Td\n");
        for line in lines {
            stream.push_str(&format!("({}) Tj T*\n", escape(line)));
        }
        stream.push_str("ET\n");
        objects.push(format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 3 0 R >> >> /Contents {} 0 R >>",
            6 + 2 * i
        ));
        objects.push(format!("<< /Length {} >>\nstream\n{stream}endstream", stream.len()));
    }

    let mut out: Vec<u8> = b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n".to_vec();
    let mut offsets = Vec::with_capacity(objects.len());
    for (i, body) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{body}\nendobj\n", i + 1).as_bytes());
    }
    let xref_at = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes());
    for offset in offsets {
        out.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(
        format!("trailer\n<< /Size {} /Root 1 0 R /Info 4 0 R >>\nstartxref\n{xref_at}\n%%EOF\n", objects.len() + 1)
            .as_bytes(),
    );
    out
}

fn zip_archive(files: &[(&str, &[u8], u32)]) -> Result<Vec<u8>> {
    use zip::write::SimpleFileOptions;
    let stamp = zip::DateTime::from_date_and_time(2026, 11, 2, 9, 30, 0).context("bad zip date")?;
    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (name, data, mode) in files {
        let options = SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated)
            .last_modified_time(stamp)
            .unix_permissions(*mode);
        writer.start_file(*name, options)?;
        writer.write_all(data)?;
    }
    Ok(writer.finish()?.into_inner())
}

fn tar_gz(files: &[(&str, &[u8])]) -> Result<Vec<u8>> {
    let gz = flate2::GzBuilder::new().mtime(0).write(Vec::new(), flate2::Compression::default());
    let mut builder = tar::Builder::new(gz);
    for (name, data) in files {
        let mut header = tar::Header::new_gnu();
        header.set_size(data.len() as u64);
        header.set_mode(0o644);
        header.set_mtime(1_793_612_800);
        builder.append_data(&mut header, name, *data)?;
    }
    Ok(builder.into_inner()?.finish()?)
}

fn docx(paragraphs: &[String]) -> Result<Vec<u8>> {
    let body: String = paragraphs
        .iter()
        .map(|p| format!("<w:p><w:r><w:t xml:space=\"preserve\">{p}</w:t></w:r></w:p>"))
        .collect();
    let document = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n\
         <w:document xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\"><w:body>{body}\
         <w:sectPr><w:pgSz w:w=\"12240\" w:h=\"15840\"/></w:sectPr></w:body></w:document>"
    );
    let content_types = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n\
        <Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\">\
        <Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/>\
        <Default Extension=\"xml\" ContentType=\"application/xml\"/>\
        <Override PartName=\"/word/document.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml\"/>\
        </Types>";
    let rels = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n\
        <Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">\
        <Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument\" Target=\"word/document.xml\"/>\
        </Relationships>";
    zip_archive(&[
        ("[Content_Types].xml", content_types.as_bytes(), 0o644),
        ("_rels/.rels", rels.as_bytes(), 0o644),
        ("word/document.xml", document.as_bytes(), 0o644),
    ])
}

#[cfg(unix)]
fn make_executable(path: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o755))?;
    Ok(())
}

#[cfg(not(unix))]
fn make_executable(_path: &Path) -> Result<()> {
    Ok(())
}

fn images(g: &mut Gen) -> Result<()> {
    g.put("images/logo.png", "PNG with transparency", png_bytes(&logo())?)?;
    let photo = photo(&mut g.rng)?;
    g.put("images/photo.jpg", "JPEG photo, already compressed", photo)?;
    g.put("images/diagram.svg", "SVG, text that compresses well", DIAGRAM_SVG)?;
    g.put("images/spinner.gif", "animated GIF", spinner()?)?;
    Ok(())
}

fn pdfs(g: &mut Gen) -> Result<()> {
    let mut invoice = vec![
        "INVOICE 2026-1187".to_string(),
        "".to_string(),
        "Bill to: Example Customer Ltd, 1 Sample Street, Testville".to_string(),
        "Date: 2026-11-02          Due: 2026-12-02".to_string(),
        "".to_string(),
        "Item                               Qty      Price      Total".to_string(),
    ];
    let mut total = 0u32;
    for (item, qty, price) in [("Consulting (hours)", 12, 140), ("Support plan (months)", 3, 90), ("Setup fee", 1, 250)] {
        total += qty * price;
        invoice.push(format!("{item:<34} {qty:>3} {price:>10}.00 {:>10}.00", qty * price));
    }
    invoice.push("".to_string());
    invoice.push(format!("Total due (EUR): {total}.00"));
    invoice.push("Payment reference: SAMPLE-ONLY (not a real invoice)".to_string());
    g.put("pdfs/invoice.pdf", "one-page PDF", pdf("Invoice 2026-1187", &[invoice]))?;

    let pages: Vec<Vec<String>> = (1..=6)
        .map(|page| {
            let mut lines = vec![format!("qrx transfer protocol - section {page}"), String::new()];
            for _ in 0..44 {
                let n = g.rng.random_range(8..13);
                lines.push(g.sentence(n));
            }
            lines.push(String::new());
            lines.push(format!("page {page} of 6"));
            lines
        })
        .collect();
    g.put("pdfs/spec.pdf", "six-page PDF", pdf("qrx transfer protocol", &pages))?;
    Ok(())
}

fn archives(g: &mut Gen) -> Result<()> {
    let readme = format!("# qrx 0.1.0\n\n{}\n", g.paragraph(6));
    let changelog = format!("# Changelog\n\n## 0.1.0\n\n- {}\n- {}\n- {}\n", g.sentence(7), g.sentence(9), g.sentence(6));
    let license = "MIT License\n\nPermission is hereby granted, free of charge, to any person obtaining a copy\nof this software (sample text for transfer tests).\n";
    let binary = g.random_bytes(40 * 1024);
    let zip = zip_archive(&[
        ("qrx-0.1.0/README.md", readme.as_bytes(), 0o644),
        ("qrx-0.1.0/CHANGELOG.md", changelog.as_bytes(), 0o644),
        ("qrx-0.1.0/LICENSE", license.as_bytes(), 0o644),
        ("qrx-0.1.0/bin/qrx", &binary, 0o755),
    ])?;
    g.put("archives/release.zip", "ZIP with a binary inside", zip)?;

    let mut sql = String::from("-- sample database dump\nCREATE TABLE users (id INTEGER PRIMARY KEY, name TEXT, email TEXT);\n");
    for id in 1..=600 {
        let name = WORDS[g.rng.random_range(0..WORDS.len())];
        sql.push_str(&format!("INSERT INTO users VALUES ({id}, '{name}{id}', '{name}{id}@example.com');\n"));
    }
    let settings = "retention_days = 30\ncompress = true\ntarget = \"/var/backups/app\"\n";
    let tgz = tar_gz(&[("backup/users.sql", sql.as_bytes()), ("backup/settings.toml", settings.as_bytes())])?;
    g.put("archives/backup.tar.gz", "gzipped tar", tgz)?;
    Ok(())
}

fn docs(g: &mut Gen) -> Result<()> {
    let readme = format!(
        "# Sample project\n\n{}\n\n## Install\n\n```sh\ncargo install --path .\n```\n\n## Usage\n\n{}\n\n| Flag | Meaning |\n|---|---|\n| `--fps` | frames per second |\n| `--qr-version` | code density |\n",
        g.paragraph(4),
        g.paragraph(5)
    );
    g.put("docs/README.md", "Markdown", readme)?;

    let notes: String = (1..=40).map(|i| format!("{i:>2}. {}\n", g.sentence(9))).collect();
    g.put("docs/notes.txt", "plain text", notes)?;

    let paragraphs: Vec<String> = std::iter::once("Quarterly transfer report".to_string())
        .chain((0..12).map(|_| g.paragraph(5)))
        .collect();
    g.put("docs/report.docx", "Word document (a ZIP of XML)", docx(&paragraphs)?)?;

    let mut csv = String::from("id,name,email,amount,date\n");
    for id in 1..=400 {
        let name = WORDS[g.rng.random_range(0..WORDS.len())];
        let amount = g.rng.random_range(100..99_999) as f64 / 100.0;
        csv.push_str(&format!(
            "{id},{name}-{id},{name}.{id}@example.com,{amount:.2},2026-{:02}-{:02}\n",
            g.rng.random_range(1..=12),
            g.rng.random_range(1..=28)
        ));
    }
    g.put("docs/data.csv", "CSV, 400 rows", csv)?;

    g.put(
        "docs/config.json",
        "JSON",
        "{\n  \"name\": \"sample-service\",\n  \"port\": 8080,\n  \"log_level\": \"info\",\n  \"features\": { \"metrics\": true, \"tracing\": false },\n  \"upstreams\": [\"http://localhost:9001\", \"http://localhost:9002\"]\n}\n",
    )?;

    let mut yaml = String::from("openapi: 3.0.3\ninfo:\n  title: Sample API\n  version: 1.0.0\npaths:\n");
    for resource in ["users", "orders", "invoices", "files", "sessions"] {
        yaml.push_str(&format!(
            "  /{resource}:\n    get:\n      summary: List {resource}\n      responses:\n        '200':\n          description: OK\n    post:\n      summary: Create one of {resource}\n      responses:\n        '201':\n          description: Created\n  /{resource}/{{id}}:\n    get:\n      summary: Fetch one of {resource}\n      parameters:\n        - name: id\n          in: path\n          required: true\n          schema:\n            type: string\n      responses:\n        '200':\n          description: OK\n        '404':\n          description: Not found\n"
        ));
    }
    g.put("docs/openapi.yaml", "YAML", yaml)?;
    Ok(())
}

fn project(g: &mut Gen) -> Result<()> {
    g.put(
        "project/Cargo.toml",
        "manifest",
        "[package]\nname = \"sample-app\"\nversion = \"0.3.1\"\nedition = \"2021\"\n\n[dependencies]\n",
    )?;
    g.put(
        "project/package.json",
        "manifest",
        "{\n  \"name\": \"sample-app-ui\",\n  \"version\": \"0.3.1\",\n  \"private\": true,\n  \"scripts\": { \"build\": \"vite build\", \"test\": \"vitest run\" }\n}\n",
    )?;
    g.put(
        "project/Makefile",
        "tabs must survive",
        ".PHONY: build test\n\nbuild:\n\tcargo build --release\n\ntest:\n\tcargo test\n",
    )?;
    g.put(
        "project/src/main.rs",
        "source",
        "mod utils;\n\nfn main() {\n    let total = utils::sum(&[1, 2, 3]);\n    println!(\"total = {total}\");\n}\n",
    )?;
    g.put(
        "project/src/utils/mod.rs",
        "nested folder",
        "pub fn sum(values: &[i64]) -> i64 {\n    values.iter().sum()\n}\n\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn sums() {\n        assert_eq!(super::sum(&[2, 2]), 4);\n    }\n}\n",
    )?;
    g.put(
        "project/tests/integration_test.rs",
        "source",
        "#[test]\nfn it_works() {\n    assert_eq!(2 + 2, 4);\n}\n",
    )?;
    g.put("project/scripts/build.sh", "executable bit set", "#!/bin/sh\nset -eu\ncargo build --release\necho \"built\"\n")?;
    make_executable(&g.root.join("project/scripts/build.sh"))?;

    let notes = format!("# Design notes\n\n{}\n", g.paragraph(5));
    g.put("project/docs/design notes.md", "space in the name", notes)?;
    g.put(
        "project/docs/\u{fc}berblick.md",
        "non-ASCII name and content",
        "# \u{dc}berblick\n\nGr\u{fc}\u{df}e aus dem Beispielprojekt. \u{4f60}\u{597d} \u{2014} caf\u{e9} \u{2713}\n",
    )?;

    fs::create_dir_all(g.root.join("project/assets/empty"))?;
    g.index.push(("project/assets/empty/".to_string(), "empty folder".to_string()));

    g.put(
        "project/.claude/settings.json",
        "dot folder: inert Claude Code settings",
        "{\n  \"permissions\": {\n    \"allow\": [],\n    \"deny\": []\n  }\n}\n",
    )?;
    g.put(
        "project/.claude/commands/review.md",
        "dot folder, nested",
        "Sample fixture for qrx transfer tests; it does nothing useful.\n\nReview the current diff and list possible bugs.\n",
    )?;
    g.put(
        "project/.github/workflows/ci.yml",
        "dot folder, nested",
        "name: ci\non: [push, pull_request]\njobs:\n  test:\n    runs-on: ubuntu-latest\n    steps:\n      - uses: actions/checkout@v4\n      - run: cargo test\n",
    )?;
    g.put(
        "project/.vscode/settings.json",
        "dot folder",
        "{\n  \"editor.formatOnSave\": true,\n  \"rust-analyzer.check.command\": \"clippy\"\n}\n",
    )?;
    g.put("project/.gitignore", "dot file", "target/\nnode_modules/\n*.log\n.DS_Store\n")?;
    g.put(
        "project/.editorconfig",
        "dot file",
        "root = true\n\n[*]\nindent_style = space\nindent_size = 4\nend_of_line = lf\ninsert_final_newline = true\n\n[Makefile]\nindent_style = tab\n",
    )?;
    g.put(
        "project/.env",
        "dot file, fake values only",
        "# Sample values for transfer tests. Nothing here is a real secret.\nDATABASE_URL=postgres://app:not-a-real-password@localhost:5432/app_dev\nAPI_KEY=sample-key-not-a-secret\nDEBUG=true\n",
    )?;
    Ok(())
}

fn edge(g: &mut Gen) -> Result<()> {
    g.put("edge/empty.txt", "zero bytes", b"")?;
    g.put("edge/one-byte.bin", "one byte", [0x5Au8])?;
    let random = g.random_bytes(256 * 1024);
    g.put("edge/random-256k.bin", "random, will not compress", random)?;
    g.put("edge/zeros-1m.bin", "all zeros, compresses to almost nothing", vec![0u8; 1024 * 1024])?;
    Ok(())
}

fn readme(g: &Gen) -> Result<()> {
    let mut text = String::from(
        "# Samples\n\nSmall, realistic developer files for trying and testing `qrx`.\nGenerated by `cargo run --example gen-samples` (or `make samples`); every run gives the same bytes.\nDo not edit by hand.\n\n| File | Size | Why it is here |\n|---|---:|---|\n",
    );
    let mut total = 0u64;
    for (rel, purpose) in &g.index {
        let size = if rel.ends_with('/') { 0 } else { fs::metadata(g.root.join(rel))?.len() };
        total += size;
        let shown = if rel.ends_with('/') { "-".to_string() } else { format!("{size}") };
        text.push_str(&format!("| `{rel}` | {shown} | {purpose} |\n"));
    }
    text.push_str(&format!("\nTotal: {total} bytes in {} entries.\n", g.index.len()));
    fs::write(g.root.join("README.md"), text)?;
    Ok(())
}

fn main() -> Result<()> {
    let root = PathBuf::from(std::env::args().nth(1).unwrap_or_else(|| "samples".to_string()));
    let readme_text = fs::read_to_string(root.join("README.md")).unwrap_or_default();
    let used = fs::read_dir(&root).is_ok_and(|mut entries| entries.next().is_some());
    if used && !readme_text.contains("cargo run --example gen-samples") {
        bail!("{} holds other files; give an empty folder or an earlier samples folder", root.display());
    }
    for dir in ["images", "pdfs", "archives", "docs", "project", "edge"] {
        let path = root.join(dir);
        if path.exists() {
            fs::remove_dir_all(&path).with_context(|| format!("cannot clear {}", path.display()))?;
        }
    }
    fs::create_dir_all(&root)?;

    let mut g = Gen { root, rng: StdRng::seed_from_u64(SEED), index: Vec::new() };
    images(&mut g)?;
    pdfs(&mut g)?;
    archives(&mut g)?;
    docs(&mut g)?;
    project(&mut g)?;
    edge(&mut g)?;
    readme(&g)?;

    println!("wrote {} entries to {}", g.index.len(), g.root.display());
    Ok(())
}
