use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::Request;
use hyper::header::{CONNECTION, CONTENT_TYPE, HOST};
use hyper_util::rt::TokioIo;
use serde_json::Value;
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};

#[derive(Debug)]
pub struct JsonResponse {
    pub status: u16,
    pub body: Value,
}

pub async fn post_json<S>(
    io: S,
    authority: &str,
    path: &str,
    body: &Value,
) -> Result<JsonResponse, String>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let payload =
        serde_json::to_vec(body).map_err(|e| format!("encode the request to {path}: {e}"))?;
    let request = Request::post(path)
        .header(HOST, authority)
        .header(CONTENT_TYPE, "application/json")
        .header(CONNECTION, "close")
        .body(Full::new(Bytes::from(payload)))
        .map_err(|e| format!("build POST {path}: {e}"))?;
    send(io, authority, request).await
}

pub async fn get_json<S>(io: S, authority: &str, path: &str) -> Result<JsonResponse, String>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let request = Request::get(path)
        .header(HOST, authority)
        .header(CONNECTION, "close")
        .body(Full::new(Bytes::new()))
        .map_err(|e| format!("build GET {path}: {e}"))?;
    send(io, authority, request).await
}

pub async fn put_bytes<S>(
    io: S,
    authority: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Vec<u8>,
) -> Result<JsonResponse, String>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let mut request = Request::put(path)
        .header(HOST, authority)
        .header(CONTENT_TYPE, "application/octet-stream")
        .header(CONNECTION, "close");
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    let request = request
        .body(Full::new(Bytes::from(body)))
        .map_err(|e| format!("build PUT {path}: {e}"))?;
    send(io, authority, request).await
}

pub async fn get_to<S, W>(io: S, authority: &str, path: &str, out: &mut W) -> Result<u64, String>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    W: AsyncWrite + Unpin,
{
    let request = Request::get(path)
        .header(HOST, authority)
        .header(CONNECTION, "close")
        .body(Full::new(Bytes::new()))
        .map_err(|e| format!("build GET {path}: {e}"))?;
    let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(io))
        .await
        .map_err(|e| format!("HTTP handshake with {authority}: {e}"))?;
    let exchange = async {
        let response = sender
            .send_request(request)
            .await
            .map_err(|e| format!("GET {path} to {authority}: {e}"))?;
        drop(sender);
        let status = response.status().as_u16();
        let mut body = response.into_body();
        if status != 200 {
            let bytes = body
                .collect()
                .await
                .map_err(|e| format!("read the answer of GET {path}: {e}"))?
                .to_bytes();
            return Err(format!(
                "GET {path} answered HTTP {status}: {}",
                String::from_utf8_lossy(&bytes)
            ));
        }
        let mut written = 0u64;
        while let Some(frame) = body.frame().await {
            let frame = frame.map_err(|e| format!("read the body of GET {path}: {e}"))?;
            if let Ok(data) = frame.into_data() {
                out.write_all(&data)
                    .await
                    .map_err(|e| format!("write the body of GET {path}: {e}"))?;
                written += u64::try_from(data.len()).expect("a frame length fits in u64");
            }
        }
        out.flush()
            .await
            .map_err(|e| format!("write the body of GET {path}: {e}"))?;
        Ok::<_, String>(written)
    };
    let (exchanged, connection) = tokio::join!(exchange, conn);
    let written = exchanged?;
    connection.map_err(|e| format!("HTTP connection to {authority}: {e}"))?;
    Ok(written)
}

async fn send<S>(io: S, authority: &str, request: Request<Full<Bytes>>) -> Result<JsonResponse, String>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let what = format!("{} {}", request.method(), request.uri().path());
    let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(io))
        .await
        .map_err(|e| format!("HTTP handshake with {authority}: {e}"))?;
    let exchange = async {
        let response = sender
            .send_request(request)
            .await
            .map_err(|e| format!("{what} to {authority}: {e}"))?;
        drop(sender);
        let status = response.status().as_u16();
        let bytes = response
            .into_body()
            .collect()
            .await
            .map_err(|e| format!("read the response of {what}: {e}"))?
            .to_bytes();
        Ok::<_, String>((status, bytes))
    };
    let (exchanged, connection) = tokio::join!(exchange, conn);
    let (status, bytes) = exchanged?;
    connection.map_err(|e| format!("HTTP connection to {authority}: {e}"))?;
    let body = serde_json::from_slice(&bytes).map_err(|e| {
        format!(
            "{what} answered HTTP {status} with a body that is not JSON ({e}): {}",
            String::from_utf8_lossy(&bytes)
        )
    })?;
    Ok(JsonResponse { status, body })
}
