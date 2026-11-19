//! 웹 UI가 아직 빌드되지 않았어도 컴파일되도록 dist 폴더를 보장한다.
//! (비어 있으면 서버가 "Web UI is not built" 응답을 준다)

fn main() {
    let dist = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../apps/web/dist");
    std::fs::create_dir_all(&dist).expect("failed to create apps/web/dist");
    println!("cargo:rerun-if-changed=../../apps/web/dist");
}
