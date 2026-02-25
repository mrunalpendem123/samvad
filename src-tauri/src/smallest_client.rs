use anyhow::Result;
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use std::time::Duration;
use tokio::sync::mpsc;
use tokio_tungstenite::{
    connect_async,
    tungstenite::{client::ClientRequestBuilder, Message},
};

#[derive(Debug)]
pub enum SmallestStreamEvent {
    Audio(Vec<i16>),
    Finalize,
}

pub struct SmallestStream {
    sender: mpsc::Sender<SmallestStreamEvent>,
    join: tauri::async_runtime::JoinHandle<Result<String>>,
}

impl SmallestStream {
    pub fn start(api_key: String) -> Result<Self> {
        let (sender, mut receiver) = mpsc::channel::<SmallestStreamEvent>(32);

        let join = tauri::async_runtime::spawn(async move {
            let url = "wss://waves-api.smallest.ai/api/v1/pulse/get_text?language=multi&encoding=linear16&sample_rate=16000";
            log::info!("Smallest: connecting to {}", url);
            let uri = url.parse()?;
            let request = ClientRequestBuilder::new(uri)
                .with_header("Authorization", format!("Bearer {}", api_key));

            let (ws_stream, _) = connect_async(request).await?;
            log::info!("Smallest: WebSocket connected");
            let (mut write, mut read) = ws_stream.split();

            let mut last_final: Option<String> = None;
            let mut finalize_sent = false;
            let mut send_buffer: Vec<i16> = Vec::new();
            const CHUNK_SAMPLES: usize = 2048; // 4096 bytes at 16-bit PCM

            loop {
                if finalize_sent {
                    let message = match tokio::time::timeout(Duration::from_secs(10), read.next())
                        .await
                    {
                        Ok(Some(Ok(msg))) => Some(msg),
                        Ok(Some(Err(e))) => return Err(anyhow::anyhow!(e)),
                        Ok(None) => None,
                        Err(_) => None,
                    };

                    if let Some(msg) = message {
                        if let Some(final_text) = handle_ws_message(msg, &mut last_final)? {
                            return Ok(final_text);
                        }
                        continue;
                    }

                    return Ok(last_final.unwrap_or_default());
                }

                tokio::select! {
                    maybe_event = receiver.recv() => {
                        match maybe_event {
                            Some(SmallestStreamEvent::Audio(samples)) => {
                                if !samples.is_empty() {
                                    send_buffer.extend(samples);
                                    while send_buffer.len() >= CHUNK_SAMPLES {
                                        let chunk: Vec<i16> = send_buffer.drain(..CHUNK_SAMPLES).collect();
                                        let bytes = encode_linear16(chunk);
                                        log::debug!("Smallest: sending {} bytes", bytes.len());
                                        write.send(Message::Binary(bytes)).await?;
                                    }
                                }
                            }
                            Some(SmallestStreamEvent::Finalize) => {
                                if !send_buffer.is_empty() {
                                    let bytes = encode_linear16(send_buffer.split_off(0));
                                    log::debug!("Smallest: flushing {} bytes", bytes.len());
                                    write.send(Message::Binary(bytes)).await?;
                                }
                                let finalize_payload = serde_json::json!({ "type": "end" }).to_string();
                                write.send(Message::Text(finalize_payload)).await?;
                                finalize_sent = true;
                            }
                            None => {
                                if !send_buffer.is_empty() {
                                    let bytes = encode_linear16(send_buffer.split_off(0));
                                    log::debug!("Smallest: flushing {} bytes", bytes.len());
                                    write.send(Message::Binary(bytes)).await?;
                                }
                                let finalize_payload = serde_json::json!({ "type": "end" }).to_string();
                                write.send(Message::Text(finalize_payload)).await?;
                                finalize_sent = true;
                            }
                        }
                    }
                    maybe_msg = read.next() => {
                        match maybe_msg {
                            Some(Ok(msg)) => {
                                if let Some(final_text) = handle_ws_message(msg, &mut last_final)? {
                                    return Ok(final_text);
                                }
                            }
                            Some(Err(e)) => return Err(anyhow::anyhow!(e)),
                            None => return Ok(last_final.unwrap_or_default()),
                        }
                    }
                }
            }
        });

        Ok(Self { sender, join })
    }

    pub fn try_send_audio(&self, samples: Vec<i16>) {
        if samples.is_empty() {
            return;
        }
        let _ = self.sender.try_send(SmallestStreamEvent::Audio(samples));
    }

    pub async fn finalize(self) -> Result<String> {
        let _ = self.sender.send(SmallestStreamEvent::Finalize).await;
        match self.join.await {
            Ok(result) => result,
            Err(e) => Err(anyhow::anyhow!("Smallest stream task failed: {}", e)),
        }
    }

    pub fn abort(self) {
        self.join.abort();
    }
}

fn encode_linear16(samples: Vec<i16>) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(samples.len() * 2);
    for sample in samples {
        bytes.extend_from_slice(&sample.to_le_bytes());
    }
    bytes
}

#[derive(Debug, Deserialize)]
struct SmallestWsResponse {
    transcript: Option<String>,
    #[serde(default)]
    full_transcript: Option<String>,
    #[serde(default)]
    is_final: bool,
    #[serde(default)]
    is_last: bool,
    status: Option<String>,
    error: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct SmallestTranscriptionResponse {
    pub transcription: String,
}

fn handle_ws_message(msg: Message, last_final: &mut Option<String>) -> Result<Option<String>> {
    match msg {
        Message::Text(text) => {
            log::debug!("Smallest: WS text: {}", text);
            let payload: SmallestWsResponse = serde_json::from_str(&text)?;
            if matches!(payload.status.as_deref(), Some("error")) {
                let detail = payload.error.unwrap_or_else(|| "Unknown error".to_string());
                return Err(anyhow::anyhow!("Smallest API error: {}", detail));
            }

            if payload.is_final {
                if let Some(ref transcript) = payload
                    .full_transcript
                    .as_ref()
                    .or(payload.transcript.as_ref())
                {
                    log::debug!("Smallest: final transcript: {}", transcript);
                    *last_final = Some(transcript.to_string());
                }
            }

            if payload.is_last {
                if let Some(transcript) = payload
                    .full_transcript
                    .or(payload.transcript)
                {
                    log::debug!("Smallest: last transcript: {}", transcript);
                    return Ok(Some(transcript));
                }
                return Ok(last_final.clone());
            }
        }
        Message::Binary(_) => {}
        Message::Close(_) => return Ok(last_final.clone()),
        _ => {}
    }

    Ok(None)
}
