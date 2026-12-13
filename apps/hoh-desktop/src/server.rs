//! Local desktop companion. The endpoint is issued once, over the private parent pipe.
fn main() -> Result<(), Box<dyn std::error::Error>> {
    hoh_desktop::electron::run()
}
