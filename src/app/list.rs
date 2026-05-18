//! List use case - displays installed web apps.

use eyre::Result;

use crate::domain::AppKind;
use crate::infra::RegistryCache;

pub async fn list_flow() -> Result<()> {
    let cache = RegistryCache::load().await?;
    let apps = cache.get_all();
    if apps.is_empty() {
        println!("No apps installed.");
        return Ok(());
    }
    for app in apps {
        println!(
            "{}  [{}]  -> {}",
            app.name,
            match app.kind {
                AppKind::ManagedPwa => "managed-pwa",
                AppKind::AppWindow => "--app",
            },
            app.exec
        );
    }
    Ok(())
}
