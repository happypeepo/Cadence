//! Linux AT-SPI + Wayland libei insertion probe used by `tools/linux-test/wayland-e2e.sh`.
//!
//! Usage (inside an AT-SPI / Wayland session with `CADENCE_EXPERIMENTAL_INSERT=1`):
//!   cargo run -p cadence-desktop --example insert_linux -- "Hello from Cadence Wayland"

fn main() -> anyhow::Result<()> {
    #[cfg(not(target_os = "linux"))]
    {
        anyhow::bail!("insert_linux example only runs on Linux");
    }

    #[cfg(target_os = "linux")]
    {
        use std::time::{Duration, Instant};
        let text = std::env::args()
            .nth(1)
            .unwrap_or_else(|| "Hello from Cadence Wayland".to_string());
        let deadline = Instant::now() + Duration::from_secs(5);
        let target = loop {
            if let Some(t) = cadence_desktop_lib::insert::capture_target() {
                break t;
            }
            if Instant::now() >= deadline {
                anyhow::bail!(
                    "no verified AT-SPI editable target found within 5s (is CADENCE_EXPERIMENTAL_INSERT=1 set?)"
                );
            }
            std::thread::sleep(Duration::from_millis(100));
        };
        cadence_desktop_lib::insert::paste_to_target(&target, &text)?;
        println!("ok");
        Ok(())
    }
}
