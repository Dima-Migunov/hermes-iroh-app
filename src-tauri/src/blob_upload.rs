//! Temporary iroh-blobs provider for inbound attachment uploads.
//!
//! The server sidecar pulls blobs from this client's existing endpoint while a prompt
//! with blob attachments is pending. Tickets are bearer credentials: they are returned
//! only for transient prompt serialization and never stored, logged, or persisted.

use std::collections::HashMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use base64::{engine::general_purpose::STANDARD, Engine as _};
use iroh::endpoint::{Connection, Endpoint};
use iroh::protocol::{AcceptError, ProtocolHandler};
use iroh::EndpointId;
use iroh_blobs::api::TempTag;
use iroh_blobs::store::fs::options::Options as FsOptions;
use iroh_blobs::store::fs::FsStore;
use iroh_blobs::store::GcConfig;
use iroh_blobs::ticket::BlobTicket;
use iroh_blobs::{BlobFormat, BlobsProtocol};
use tokio::sync::Mutex;

use crate::errors::AppError;
use crate::protocol::{AttachmentPayload, AttachmentTickets};
use crate::storage::atomic_file::prepare_private_dir;

/// Removes leftover temporary upload data from a previous process run.
pub fn cleanup_stale_uploads(root: &Path) {
    let _ = std::fs::remove_dir_all(root);
}

struct UploadGroup {
    protocol: BlobsProtocol,
    dir: PathBuf,
    requests: usize,
}

struct ActiveUpload {
    node_id: EndpointId,
    _tags: Vec<TempTag>,
}

struct Inner {
    groups: HashMap<EndpointId, UploadGroup>,
    active: HashMap<String, ActiveUpload>,
}

pub struct BlobUploadService {
    root: Option<PathBuf>,
    inner: Mutex<Inner>,
}

impl BlobUploadService {
    pub fn new(root: Option<PathBuf>) -> Self {
        Self {
            root,
            inner: Mutex::new(Inner {
                groups: HashMap::new(),
                active: HashMap::new(),
            }),
        }
    }

    /// Imports every attachment as a raw blob and returns its ticket, keyed by attachment id.
    ///
    /// The temporary upload stays alive under `request_id` until [`Self::cleanup`] or
    /// [`Self::cleanup_all`].
    pub async fn prepare(
        &self,
        request_id: &str,
        attachments: &[AttachmentPayload],
        blobs_node_id: &str,
        endpoint: &Endpoint,
    ) -> Result<AttachmentTickets, AppError> {
        let root = self.root.as_ref().ok_or_else(|| {
            AppError::internal("The temporary attachment store is not configured.")
        })?;
        let expected: EndpointId = blobs_node_id
            .parse()
            .map_err(|_| AppError::internal("The server blob node id is invalid."))?;
        let mut inner = self.inner.lock().await;
        if inner.active.contains_key(request_id) {
            return Err(AppError::internal(
                "A temporary attachment upload already exists for this request.",
            ));
        }

        let mut created_group = false;
        let protocol = match inner.groups.get(&expected) {
            Some(group) => group.protocol.clone(),
            None => {
                prepare_private_dir(root).map_err(|_| {
                    AppError::internal("The temporary attachment store could not be created.")
                })?;
                let dir = root.join(format!("upload-{}", uuid::Uuid::new_v4()));
                prepare_private_dir(&dir).map_err(|_| {
                    AppError::internal("The temporary attachment store could not be created.")
                })?;
                let mut options = FsOptions::new(&dir);
                options.gc = Some(GcConfig {
                    interval: Duration::from_secs(1),
                    add_protected: None,
                });
                let store = match FsStore::load_with_opts(dir.join("blobs.db"), options).await {
                    Ok(store) => store,
                    Err(_) => {
                        let _ = std::fs::remove_dir_all(&dir);
                        return Err(AppError::internal(
                            "The temporary attachment store could not be opened.",
                        ));
                    }
                };
                let protocol = BlobsProtocol::new(&store, None);
                inner.groups.insert(
                    expected,
                    UploadGroup {
                        protocol: protocol.clone(),
                        dir,
                        requests: 0,
                    },
                );
                created_group = true;
                protocol
            }
        };
        let mut tickets = AttachmentTickets::new();
        let mut tags = Vec::new();
        for attachment in attachments {
            match prepare_attachment(&protocol, endpoint, attachment).await {
                Ok((ticket, tag)) => {
                    tickets.insert(attachment.id.clone(), ticket);
                    tags.push(tag);
                }
                Err(error) => {
                    tags.clear();
                    let removed_group = if created_group {
                        inner.groups.remove(&expected)
                    } else {
                        None
                    };
                    drop(inner);
                    if let Some(group) = removed_group {
                        let _ = group.protocol.shutdown().await;
                        let _ = std::fs::remove_dir_all(&group.dir);
                    }
                    return Err(error);
                }
            }
        }
        if let Some(group) = inner.groups.get_mut(&expected) {
            group.requests += 1;
        }
        inner.active.insert(
            request_id.to_owned(),
            ActiveUpload {
                node_id: expected,
                _tags: tags,
            },
        );
        Ok(tickets)
    }

    /// Stops serving and removes the temporary blobs for one prompt request.
    pub async fn cleanup(&self, request_id: &str) {
        let removed_group = {
            let mut inner = self.inner.lock().await;
            let Some(active) = inner.active.remove(request_id) else {
                return;
            };
            let node_id = active.node_id;
            let remaining = inner
                .active
                .values()
                .any(|upload| upload.node_id == node_id);
            let removed_group = if remaining {
                if let Some(group) = inner.groups.get_mut(&node_id) {
                    group.requests = group.requests.saturating_sub(1);
                }
                None
            } else {
                inner.groups.remove(&node_id)
            };
            drop(active);
            removed_group
        };
        if let Some(group) = removed_group {
            let _ = group.protocol.shutdown().await;
            let _ = std::fs::remove_dir_all(&group.dir);
        }
    }

    /// Stops every active upload, used on disconnect and shutdown.
    pub async fn cleanup_all(&self) {
        let (groups, active) = {
            let mut inner = self.inner.lock().await;
            (
                std::mem::take(&mut inner.groups),
                std::mem::take(&mut inner.active),
            )
        };
        drop(active);
        for (_, group) in groups {
            let _ = group.protocol.shutdown().await;
            let _ = std::fs::remove_dir_all(&group.dir);
        }
    }

    async fn protocol_for(&self, remote: EndpointId) -> Option<BlobsProtocol> {
        let inner = self.inner.lock().await;
        inner
            .groups
            .get(&remote)
            .map(|group| group.protocol.clone())
    }
}

async fn prepare_attachment(
    protocol: &BlobsProtocol,
    endpoint: &Endpoint,
    attachment: &AttachmentPayload,
) -> Result<(String, TempTag), AppError> {
    let bytes = STANDARD
        .decode(&attachment.data)
        .map_err(|_| AppError::internal("An attachment could not be staged."))?;
    if bytes.len() as u64 != attachment.size {
        return Err(AppError::internal(
            "An attachment did not match its declared size.",
        ));
    }
    let tag = protocol
        .store()
        .blobs()
        .add_bytes(bytes)
        .temp_tag()
        .await
        .map_err(|_| AppError::internal("An attachment could not be staged."))?;
    let ticket = BlobTicket::new(endpoint.addr(), tag.hash(), BlobFormat::Raw);
    Ok((ticket.to_string(), tag))
}

/// Protocol handler advertising the iroh-blobs ALPN on the chat endpoint.
#[derive(Clone)]
pub struct BlobUploadHandler {
    service: Arc<BlobUploadService>,
}

impl BlobUploadHandler {
    pub fn new(service: Arc<BlobUploadService>) -> Self {
        Self { service }
    }
}

impl fmt::Debug for BlobUploadHandler {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("BlobUploadHandler")
    }
}

impl ProtocolHandler for BlobUploadHandler {
    async fn accept(&self, connection: Connection) -> Result<(), AcceptError> {
        let Some(protocol) = self.service.protocol_for(connection.remote_id()).await else {
            connection.close(1u32.into(), b"unauthorized");
            return Ok(());
        };
        protocol.accept(connection).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::AttachmentKind;
    use iroh::endpoint::presets;
    use iroh::protocol::Router;
    use iroh::SecretKey;
    use iroh_blobs::protocol::GetRequest;

    fn attachment(id: &str, bytes: &[u8]) -> AttachmentPayload {
        AttachmentPayload {
            id: id.to_owned(),
            kind: AttachmentKind::File,
            name: "notes.txt".to_owned(),
            mime: "text/plain".to_owned(),
            size: bytes.len() as u64,
            data: STANDARD.encode(bytes),
        }
    }

    async fn provider_service(
        root: &Path,
    ) -> (
        Arc<BlobUploadService>,
        Endpoint,
        Router,
        SecretKey,
        iroh::EndpointId,
    ) {
        let service = Arc::new(BlobUploadService::new(Some(root.to_path_buf())));
        let provider_secret = SecretKey::generate();
        let endpoint = Endpoint::builder(presets::Minimal)
            .secret_key(provider_secret)
            .bind()
            .await
            .expect("provider endpoint");
        let handler = BlobUploadHandler::new(Arc::clone(&service));
        let router = Router::builder(endpoint.clone())
            .accept(iroh_blobs::ALPN, handler)
            .spawn();
        let server_secret = SecretKey::generate();
        let server_id = server_secret.public();
        (service, endpoint, router, server_secret, server_id)
    }

    async fn fetch(
        endpoint: &Endpoint,
        store: &FsStore,
        ticket: &BlobTicket,
        root: &Path,
    ) -> Result<Vec<u8>, ()> {
        let connection = endpoint
            .connect(ticket.addr().clone(), iroh_blobs::ALPN)
            .await
            .map_err(|_| ())?;
        let remote = store.remote();
        let result = remote
            .execute_get(connection, GetRequest::blob(ticket.hash()))
            .await;
        if result.is_err() {
            return Err(());
        }
        let target = root.join(format!("out-{}", uuid::Uuid::new_v4()));
        store
            .blobs()
            .export(ticket.hash(), &target)
            .await
            .map_err(|_| ())?;
        std::fs::read(&target).map_err(|_| ())
    }

    async fn server_consumer(root: &Path, secret_key: Option<SecretKey>) -> (Endpoint, FsStore) {
        let mut builder = Endpoint::builder(presets::Minimal);
        if let Some(secret_key) = secret_key {
            builder = builder.secret_key(secret_key);
        }
        let endpoint = builder.bind().await.expect("consumer endpoint");
        let store = FsStore::load(root.join("consumer-store"))
            .await
            .expect("consumer store");
        (endpoint, store)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn serves_prepared_blobs_only_to_the_advertised_server_sidecar() {
        let root = tempfile::tempdir().expect("temp dir").keep();
        let (service, provider, router, server_secret, server_id) = provider_service(&root).await;
        let payload = b"hello blob".to_vec();
        let tickets = service
            .prepare(
                "request-1",
                &[attachment("a1", &payload)],
                &server_id.to_string(),
                &provider,
            )
            .await
            .expect("prepare");
        let ticket: BlobTicket = tickets["a1"].parse().expect("ticket");

        let allowed_dir = tempfile::tempdir().expect("allowed dir").keep();
        let (allowed, allowed_store) = server_consumer(&allowed_dir, Some(server_secret)).await;
        let received = tokio::time::timeout(
            Duration::from_secs(10),
            fetch(&allowed, &allowed_store, &ticket, &allowed_dir),
        )
        .await
        .expect("allowed fetch timed out")
        .expect("allowed server serves blob");
        assert_eq!(received, payload);

        let foreign_dir = tempfile::tempdir().expect("foreign dir").keep();
        let (foreign, foreign_store) = server_consumer(&foreign_dir, None).await;
        let rejected = tokio::time::timeout(
            Duration::from_secs(10),
            fetch(&foreign, &foreign_store, &ticket, &foreign_dir),
        )
        .await
        .expect("foreign fetch timed out");
        assert!(rejected.is_err(), "foreign node must not receive bytes");

        service.cleanup("request-1").await;
        assert!(std::fs::read_dir(&root).expect("root").next().is_none());
        let after_cleanup = tokio::time::timeout(
            Duration::from_secs(10),
            fetch(&allowed, &allowed_store, &ticket, &allowed_dir),
        )
        .await
        .expect("post-cleanup fetch timed out");
        assert!(
            after_cleanup.is_err(),
            "cleaned up provider must not serve bytes"
        );

        allowed.close().await;
        foreign.close().await;
        let _ = router.shutdown().await;
    }

    #[test]
    fn stale_upload_data_is_removed_at_startup() {
        let directory = tempfile::tempdir().expect("temp dir").keep();
        let root = directory.join("blob-uploads");
        let nested = root.join("upload-old");
        std::fs::create_dir_all(&nested).expect("stale dir");
        std::fs::write(nested.join("blob.data"), b"stale").expect("stale file");

        cleanup_stale_uploads(&root);

        assert!(!root.exists());
    }
}
