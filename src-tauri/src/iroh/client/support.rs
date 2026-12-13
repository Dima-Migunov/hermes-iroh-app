//! Shared test helpers for the prompt stream: read frames off a QUIC receive stream.

use iroh::endpoint::RecvStream;

/// Reads chunks until a newline arrives, the peer closes, or the read fails.
async fn read_prompt_buffer(recv: &mut RecvStream) -> Vec<u8> {
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 4096];

    loop {
        match recv.read(&mut chunk).await {
            Ok(Some(size)) => {
                buffer.extend_from_slice(&chunk[..size]);
                if buffer.contains(&b'\n') {
                    break;
                }
            }
            Ok(None) | Err(_) => break,
        }
    }

    buffer
}

pub(crate) async fn read_prompt_line(recv: &mut RecvStream) -> String {
    String::from_utf8_lossy(&read_prompt_buffer(recv).await).into_owned()
}

pub(crate) async fn read_prompt_line_with_remainder(recv: &mut RecvStream) -> (String, Vec<u8>) {
    let buffer = read_prompt_buffer(recv).await;
    let Some(newline) = buffer.iter().position(|byte| *byte == b'\n') else {
        return (String::from_utf8_lossy(&buffer).into_owned(), Vec::new());
    };
    let line = String::from_utf8_lossy(&buffer[..=newline]).into_owned();
    (line, buffer[newline + 1..].to_vec())
}
