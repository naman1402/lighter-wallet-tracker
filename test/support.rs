use lighter_wallet_tracker::data::lighter::Client;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

/// A client of a fake Lighter that answers one request per body, then returns the request lines.
pub async fn serve(
    bodies: Vec<impl AsRef<str> + Send + 'static>,
) -> (Client, JoinHandle<Vec<String>>) {
    serve_with_status("200 OK", bodies).await
}

pub async fn serve_with_status(
    status: &'static str,
    bodies: Vec<impl AsRef<str> + Send + 'static>,
) -> (Client, JoinHandle<Vec<String>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let host = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let mut requests = Vec::new();
        for body in bodies {
            let body = body.as_ref();
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            let mut chunk = [0; 4096];
            while !request.ends_with(b"\r\n\r\n") {
                let read = stream.read(&mut chunk).await.unwrap();
                assert_ne!(read, 0, "client hung up mid-request");
                request.extend_from_slice(&chunk[..read]);
            }
            let response = format!(
                "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(response.as_bytes()).await.unwrap();
            requests.push(
                String::from_utf8(request)
                    .unwrap()
                    .lines()
                    .next()
                    .unwrap()
                    .to_owned(),
            );
        }
        requests
    });
    (Client::new(&host).unwrap(), server)
}
