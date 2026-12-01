// The web UI is embedded from `ui/dist`. Build it with `pnpm build` in `ui/`
// (CI does this). Without it, a placeholder page is embedded so `cargo build`
// still works for backend development.
use std::path::Path;

fn main() {
    let dist = Path::new("ui/dist");
    if !dist.join("index.html").exists() {
        std::fs::create_dir_all(dist).expect("create ui/dist");
        std::fs::write(
            dist.join("index.html"),
            "<!doctype html><html><head><base href=\"/\" /><title>Tidepool</title></head><body><p>The web UI was not built into this binary. Run <code>pnpm install &amp;&amp; pnpm build</code> in <code>ui/</code>, then rebuild.</p></body></html>",
        )
        .expect("write placeholder index.html");
    }
    println!("cargo:rerun-if-changed=ui/dist");
}
