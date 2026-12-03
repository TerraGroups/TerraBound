use crate::{ApiError, AppState};
use axum::{
    body::{Body, Bytes},
    http::header,
    response::{IntoResponse, Response},
};
use futures_core::Stream;
use std::{
    future::Future,
    io::{self, Write},
    pin::Pin,
    sync::Arc,
    task::{Context, Poll},
};
use terrabound_core::{transform_bbox_from_wgs84, BoundaryQuery, CoordType, TerraBoundEngine};
use tokio::{
    sync::{mpsc, oneshot, OwnedSemaphorePermit},
    task::JoinHandle,
};

pub const CHUNK_BYTES: usize = 64 * 1024;
const QUEUED_CHUNKS: usize = 2;

struct Chunk {
    data: Vec<u8>,
    _permit: Arc<OwnedSemaphorePermit>,
}
impl AsRef<[u8]> for Chunk {
    fn as_ref(&self) -> &[u8] {
        &self.data
    }
}

struct ChunkWriter {
    buffer: Vec<u8>,
    sender: mpsc::Sender<Bytes>,
    permit: Arc<OwnedSemaphorePermit>,
}
impl Write for ChunkWriter {
    fn write(&mut self, mut bytes: &[u8]) -> io::Result<usize> {
        let length = bytes.len();
        while !bytes.is_empty() {
            let count = bytes.len().min(CHUNK_BYTES - self.buffer.len());
            self.buffer.extend_from_slice(&bytes[..count]);
            bytes = &bytes[count..];
            if self.buffer.len() == CHUNK_BYTES {
                self.flush()?;
            }
        }
        Ok(length)
    }
    fn flush(&mut self) -> io::Result<()> {
        if !self.buffer.is_empty() {
            let data = std::mem::replace(&mut self.buffer, Vec::with_capacity(CHUNK_BYTES));
            self.sender
                .blocking_send(Bytes::from_owner(Chunk {
                    data,
                    _permit: self.permit.clone(),
                }))
                .map_err(|_| {
                    io::Error::new(io::ErrorKind::BrokenPipe, "boundary consumer closed")
                })?;
        }
        Ok(())
    }
}

struct BoundaryStream {
    receiver: mpsc::Receiver<Bytes>,
    producer: JoinHandle<io::Result<()>>,
    _permit: Arc<OwnedSemaphorePermit>,
    finished: bool,
}
impl Stream for BoundaryStream {
    type Item = io::Result<Bytes>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        if self.finished {
            return Poll::Ready(None);
        }
        match self.receiver.poll_recv(cx) {
            Poll::Ready(Some(bytes)) => Poll::Ready(Some(Ok(bytes))),
            Poll::Pending => Poll::Pending,
            Poll::Ready(None) => match Pin::new(&mut self.producer).poll(cx) {
                Poll::Pending => Poll::Pending,
                Poll::Ready(result) => {
                    self.finished = true;
                    match result {
                        Ok(Ok(())) => Poll::Ready(None),
                        Ok(Err(error)) => Poll::Ready(Some(Err(error))),
                        Err(error) => Poll::Ready(Some(Err(io::Error::other(error)))),
                    }
                }
            },
        }
    }
}
impl Drop for BoundaryStream {
    fn drop(&mut self) {
        self.receiver.close();
        self.producer.abort();
    }
}

/// Backpressure and stream admission bound live buffers; selected geometry has no size cap.
pub async fn response(
    state: Arc<AppState>,
    engine: Arc<TerraBoundEngine>,
    query: Option<BoundaryQuery>,
    compact: bool,
    output_coord: CoordType,
) -> Result<Response, ApiError> {
    let permit = Arc::new(
        state
            .boundary_streams
            .clone()
            .try_acquire_owned()
            .map_err(|_| ApiError::busy())?,
    );
    let (sender, receiver) = mpsc::channel(QUEUED_CHUNKS);
    let (ready, started) = oneshot::channel();
    let producer_permit = permit.clone();
    let producer = tokio::task::spawn_blocking(move || {
        let items = engine
            .select_boundary_items(query.as_ref())
            .map_err(io::Error::other)?;
        if ready.send(items.len()).is_err() {
            return Ok(());
        }
        let mut writer = ChunkWriter {
            buffer: Vec::with_capacity(CHUNK_BYTES),
            sender,
            permit: producer_permit,
        };
        if compact {
            write!(
                writer,
                "{{\"code\":0,\"message\":\"success\",\"data\":{{\"coord_type\":\"{}\",\"count\":{},\"items\":[",
                output_coord.as_str(),
                items.len()
            )?;
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    writer.write_all(b",")?;
                }
                let feature = engine.load_boundary_item(item).map_err(io::Error::other)?;
                let bbox = transform_bbox_from_wgs84(feature.bbox, output_coord).to_geojson_bbox();
                serde_json::to_writer(
                    &mut writer,
                    &serde_json::json!({
                        "stable_id":feature.stable_id,"code":feature.primary_code(),
                        "code_scheme":feature.primary_scheme(),"level":feature.resolved_level(),
                        "name":feature.primary_name(),"bbox":bbox
                    }),
                )?;
            }
            writer.write_all(b"]}}")?;
        } else {
            if let Some(crs_name) = output_coord.geojson_crs_name() {
                write!(
                    writer,
                    "{{\"type\":\"FeatureCollection\",\"crs\":{{\"type\":\"name\",\"properties\":{{\"name\":\"{crs_name}\"}}}},\"numberReturned\":{},\"features\":[",
                    items.len()
                )?;
            } else {
                write!(
                    writer,
                    "{{\"type\":\"FeatureCollection\",\"numberReturned\":{},\"features\":[",
                    items.len()
                )?;
            }
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    writer.write_all(b",")?;
                }
                let record = engine.load_boundary_item(item).map_err(io::Error::other)?;
                serde_json::to_writer(
                    &mut writer,
                    &terrabound_core::geojson::Feature::with_coord_type(
                        record.as_ref(),
                        output_coord,
                    ),
                )?;
            }
            writer.write_all(b"]}")?;
        }
        writer.flush()
    });
    let count = started.await.map_err(|_| ApiError::internal())?;
    let body = Body::from_stream(BoundaryStream {
        receiver,
        producer,
        _permit: permit,
        finished: false,
    });
    Ok((
        [
            (
                header::CONTENT_TYPE,
                if compact {
                    "application/json"
                } else {
                    "application/geo+json"
                }
                .to_owned(),
            ),
            (
                header::CONTENT_DISPOSITION,
                if compact {
                    "attachment; filename=boundaries.json"
                } else {
                    "attachment; filename=boundaries.geojson"
                }
                .to_owned(),
            ),
            (
                header::HeaderName::from_static("x-terrabound-feature-count"),
                count.to_string(),
            ),
            (
                header::HeaderName::from_static("x-terrabound-coord-type"),
                output_coord.as_str().to_owned(),
            ),
        ],
        body,
    )
        .into_response())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::sync::Semaphore;

    #[tokio::test]
    async fn slow_consumer_bounds_queue_and_disconnect_stops_producer() {
        let slots = Arc::new(Semaphore::new(1));
        let permit = Arc::new(slots.clone().try_acquire_owned().unwrap());
        let (sender, mut receiver) = mpsc::channel(QUEUED_CHUNKS);
        let producer = tokio::task::spawn_blocking(move || {
            let mut writer = ChunkWriter {
                buffer: Vec::with_capacity(CHUNK_BYTES),
                sender,
                permit,
            };
            writer.write_all(&vec![b'x'; CHUNK_BYTES * 10])
        });
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            while receiver.len() != QUEUED_CHUNKS {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert!(!producer.is_finished());
        let held = receiver.recv().await.unwrap();
        assert_eq!(held.len(), CHUNK_BYTES);
        drop(receiver);
        let error = producer.await.unwrap().unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::BrokenPipe);
        assert_eq!(slots.available_permits(), 0);
        drop(held);
        assert_eq!(slots.available_permits(), 1);
    }

    #[tokio::test]
    async fn producer_failure_is_a_body_error_instead_of_clean_truncation() {
        let slots = Arc::new(Semaphore::new(1));
        let permit = Arc::new(slots.try_acquire_owned().unwrap());
        let (sender, receiver) = mpsc::channel(QUEUED_CHUNKS);
        let producer = tokio::task::spawn_blocking(move || {
            sender
                .blocking_send(Bytes::from_static(b"{\"features\":["))
                .unwrap();
            Err(io::Error::other("injected producer failure"))
        });
        let body = Body::from_stream(BoundaryStream {
            receiver,
            producer,
            _permit: permit,
            finished: false,
        });
        assert!(axum::body::to_bytes(body, 1024).await.is_err());
    }
}
