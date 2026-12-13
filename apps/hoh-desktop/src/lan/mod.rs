mod host;
mod network;
mod relay;
mod storage;
mod tls;
mod transport;

#[cfg(any(feature = "desktop", feature = "electron"))]
pub mod ipc;

pub(super) type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

fn random<const N: usize>() -> Result<[u8; N]> {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes).map_err(|_| "Could not obtain system randomness.")?;
    Ok(bytes)
}
