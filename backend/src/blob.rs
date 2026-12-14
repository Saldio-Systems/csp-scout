//! Blob store for large binaries (ADR 0012): a local directory by default (`BLOB_DIR`),
//! an S3-compatible bucket when `S3_BUCKET` is set (credentials and endpoint from the
//! usual `AWS_*` variables: `AWS_ACCESS_KEY_ID`, `AWS_SECRET_ACCESS_KEY`, `AWS_ENDPOINT`, …).

use object_store::ObjectStore;
use object_store::aws::{AmazonS3Builder, AmazonS3ConfigKey};
use object_store::local::LocalFileSystem;
use std::sync::Arc;

pub type Blobs = Arc<dyn ObjectStore>;

pub fn from_env() -> Blobs {
    // compose passes unset variables as empty strings: those count as unset.
    let set =
        |(k, v): &(String, String)| !v.is_empty() && (k == "S3_BUCKET" || k.starts_with("AWS_"));
    let env: Vec<(String, String)> = std::env::vars().filter(set).collect();
    if let Some((_, bucket)) = env.iter().find(|(k, _)| k == "S3_BUCKET") {
        // The S3 client uses rustls without its own provider: ring, as everywhere else.
        #[allow(deprecated)]
        let _ = rustls::crypto::ring::default_provider().install_default();
        let mut b = AmazonS3Builder::new().with_bucket_name(bucket);
        for (k, v) in &env {
            if let Ok(key) = k.to_ascii_lowercase().parse::<AmazonS3ConfigKey>() {
                b = b.with_config(key, v);
            }
        }
        let s3 = b.build().expect("S3 blob store (S3_BUCKET, AWS_*)");
        tracing::info!("blob store: S3");
        return Arc::new(s3);
    }
    let dir = std::env::var("BLOB_DIR").unwrap_or_else(|_| "data/blobs".into());
    std::fs::create_dir_all(&dir).expect("create BLOB_DIR");
    tracing::info!(%dir, "blob store: local directory");
    Arc::new(LocalFileSystem::new_with_prefix(&dir).expect("BLOB_DIR"))
}
