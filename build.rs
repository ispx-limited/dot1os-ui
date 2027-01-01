use flate2::Compression;
use flate2::write::GzEncoder;
use std::env;
use std::fs;
use std::io::Write;
use std::path::Path;

fn fnv1a_mix(mut hash: u64, bytes: &[u8]) -> u64 {
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

fn write_gz(data: &[u8], dst_name: &str) {
    let out_dir = env::var("OUT_DIR").expect("OUT_DIR set by cargo");
    let mut enc = GzEncoder::new(Vec::new(), Compression::best());
    enc.write_all(data).expect("gzip write");
    let compressed = enc.finish().expect("gzip finish");
    fs::write(Path::new(&out_dir).join(dst_name), compressed).expect("write compressed asset");
}

fn main() {
    let index = fs::read("web/index.html").expect("read web/index.html");
    let style = fs::read("web/style.css").expect("read web/style.css");
    let app = fs::read("web/app.js").expect("read web/app.js");
    let ofl = fs::read("third_party/inter/OFL.txt").expect("read third_party/inter/OFL.txt");

    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    hash = fnv1a_mix(hash, &index);
    hash = fnv1a_mix(hash, &[0]);
    hash = fnv1a_mix(hash, &style);
    hash = fnv1a_mix(hash, &[0]);
    hash = fnv1a_mix(hash, &app);
    let version = format!("{hash:016x}");
    println!("cargo:rustc-env=UI_ASSET_HASH={version}");

    let index_str = String::from_utf8(index).expect("index.html is UTF-8");
    let versioned_html = index_str
        .replace("/style.css", &format!("/style.css?v={version}"))
        .replace("/theme.css", &format!("/theme.css?v={version}"))
        .replace("/app.js", &format!("/app.js?v={version}"));
    let versioned_bytes = versioned_html.as_bytes();

    write_gz(versioned_bytes, "index.html.gz");
    write_gz(&style, "style.css.gz");
    write_gz(&app, "app.js.gz");
    write_gz(&ofl, "OFL.txt.gz");

    println!("cargo:rerun-if-changed=web/index.html");
    println!("cargo:rerun-if-changed=web/style.css");
    println!("cargo:rerun-if-changed=web/app.js");
    println!("cargo:rerun-if-changed=third_party/inter/OFL.txt");
}
