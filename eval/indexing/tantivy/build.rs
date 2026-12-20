fn main() {
    println!("cargo:rerun-if-changed=src/bm25.c");
    cc::Build::new().file("src/bm25.c").compile("aligned_bm25");
}
