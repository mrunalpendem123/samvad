use crate::audio_toolkit::{apply_custom_words, filter_transcription_output};
use crate::managers::model::{EngineType, ModelManager};
use crate::smallest_client::{SmallestStream, SmallestTranscriptionResponse};
use crate::settings::{get_settings, ModelUnloadTimeout};
use anyhow::Result;
use log::{debug, error, info, warn};
use serde::Serialize;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, SystemTime};

use std::io::Cursor;
use std::path::PathBuf;
use tauri::{AppHandle, Emitter};
use transcribe_rs::{
    engines::{
        moonshine::{ModelVariant, MoonshineEngine, MoonshineModelParams},
        parakeet::{
            ParakeetEngine, ParakeetInferenceParams, ParakeetModelParams, TimestampGranularity,
        },
        whisper::{WhisperEngine, WhisperInferenceParams},
    },
    TranscriptionEngine,
};
use reqwest::header::CONTENT_TYPE;
use serde_json::Value;
use reqwest::multipart;

#[derive(Clone, Debug, Serialize)]
pub struct ModelStateEvent {
    pub event_type: String,
    pub model_id: Option<String>,
    pub model_name: Option<String>,
    pub error: Option<String>,
}

enum LoadedEngine {
    Whisper(WhisperEngine),
    Parakeet(ParakeetEngine),
    Moonshine(MoonshineEngine),
    Sarvam,
    SmallestPulse,
}

#[derive(Clone)]
pub struct TranscriptionManager {
    engine: Arc<Mutex<Option<LoadedEngine>>>,
    model_manager: Arc<ModelManager>,
    app_handle: AppHandle,
    current_model_id: Arc<Mutex<Option<String>>>,
    last_activity: Arc<AtomicU64>,
    shutdown_signal: Arc<AtomicBool>,
    watcher_handle: Arc<Mutex<Option<thread::JoinHandle<()>>>>,
    is_loading: Arc<Mutex<bool>>,
    loading_condvar: Arc<Condvar>,
    smallest_stream: Arc<Mutex<Option<SmallestStream>>>,
}

impl TranscriptionManager {
    pub fn new(app_handle: &AppHandle, model_manager: Arc<ModelManager>) -> Result<Self> {
        let manager = Self {
            engine: Arc::new(Mutex::new(None)),
            model_manager,
            app_handle: app_handle.clone(),
            current_model_id: Arc::new(Mutex::new(None)),
            last_activity: Arc::new(AtomicU64::new(
                SystemTime::now()
                    .duration_since(SystemTime::UNIX_EPOCH)
                    .unwrap()
                    .as_millis() as u64,
            )),
            shutdown_signal: Arc::new(AtomicBool::new(false)),
            watcher_handle: Arc::new(Mutex::new(None)),
            is_loading: Arc::new(Mutex::new(false)),
            loading_condvar: Arc::new(Condvar::new()),
            smallest_stream: Arc::new(Mutex::new(None)),
        };

        // Start the idle watcher
        {
            let app_handle_cloned = app_handle.clone();
            let manager_cloned = manager.clone();
            let shutdown_signal = manager.shutdown_signal.clone();
            let handle = thread::spawn(move || {
                while !shutdown_signal.load(Ordering::Relaxed) {
                    thread::sleep(Duration::from_secs(10)); // Check every 10 seconds

                    // Check shutdown signal again after sleep
                    if shutdown_signal.load(Ordering::Relaxed) {
                        break;
                    }

                    let settings = get_settings(&app_handle_cloned);
                    let timeout_seconds = settings.model_unload_timeout.to_seconds();

                    if let Some(limit_seconds) = timeout_seconds {
                        // Skip polling-based unloading for immediate timeout since it's handled directly in transcribe()
                        if settings.model_unload_timeout == ModelUnloadTimeout::Immediately {
                            continue;
                        }

                        let last = manager_cloned.last_activity.load(Ordering::Relaxed);
                        let now_ms = SystemTime::now()
                            .duration_since(SystemTime::UNIX_EPOCH)
                            .unwrap()
                            .as_millis() as u64;

                        if now_ms.saturating_sub(last) > limit_seconds * 1000 {
                            // idle -> unload
                            if manager_cloned.is_model_loaded() {
                                let unload_start = std::time::Instant::now();
                                debug!("Starting to unload model due to inactivity");

                                if let Ok(()) = manager_cloned.unload_model() {
                                    let _ = app_handle_cloned.emit(
                                        "model-state-changed",
                                        ModelStateEvent {
                                            event_type: "unloaded".to_string(),
                                            model_id: None,
                                            model_name: None,
                                            error: None,
                                        },
                                    );
                                    let unload_duration = unload_start.elapsed();
                                    debug!(
                                        "Model unloaded due to inactivity (took {}ms)",
                                        unload_duration.as_millis()
                                    );
                                }
                            }
                        }
                    }
                }
                debug!("Idle watcher thread shutting down gracefully");
            });
            *manager.watcher_handle.lock().unwrap() = Some(handle);
        }

        Ok(manager)
    }

    pub fn is_model_loaded(&self) -> bool {
        let engine = self.engine.lock().unwrap();
        engine.is_some()
    }

    pub fn unload_model(&self) -> Result<()> {
        let unload_start = std::time::Instant::now();
        debug!("Starting to unload model");

        self.cancel_smallest_streaming();

        {
            let mut engine = self.engine.lock().unwrap();
            if let Some(ref mut loaded_engine) = *engine {
                match loaded_engine {
                    LoadedEngine::Whisper(ref mut e) => e.unload_model(),
                    LoadedEngine::Parakeet(ref mut e) => e.unload_model(),
                    LoadedEngine::Moonshine(ref mut e) => e.unload_model(),
                    LoadedEngine::Sarvam => (),
                    LoadedEngine::SmallestPulse => (),
                }
            }
            *engine = None; // Drop the engine to free memory
        }
        {
            let mut current_model = self.current_model_id.lock().unwrap();
            *current_model = None;
        }

        // Emit unloaded event
        let _ = self.app_handle.emit(
            "model-state-changed",
            ModelStateEvent {
                event_type: "unloaded".to_string(),
                model_id: None,
                model_name: None,
                error: None,
            },
        );

        let unload_duration = unload_start.elapsed();
        debug!(
            "Model unloaded manually (took {}ms)",
            unload_duration.as_millis()
        );
        Ok(())
    }

    /// Unloads the model immediately if the setting is enabled and the model is loaded
    pub fn maybe_unload_immediately(&self, context: &str) {
        let settings = get_settings(&self.app_handle);
        if settings.model_unload_timeout == ModelUnloadTimeout::Immediately
            && self.is_model_loaded()
        {
            info!("Immediately unloading model after {}", context);
            if let Err(e) = self.unload_model() {
                warn!("Failed to immediately unload model: {}", e);
            }
        }
    }

    pub fn load_model(&self, model_id: &str) -> Result<()> {
        let load_start = std::time::Instant::now();
        debug!("Starting to load model: {}", model_id);

        // Emit loading started event
        let _ = self.app_handle.emit(
            "model-state-changed",
            ModelStateEvent {
                event_type: "loading_started".to_string(),
                model_id: Some(model_id.to_string()),
                model_name: None,
                error: None,
            },
        );

        let model_info = self
            .model_manager
            .get_model_info(model_id)
            .ok_or_else(|| anyhow::anyhow!("Model not found: {}", model_id))?;

        if !model_info.is_downloaded {
            let error_msg = "Model not downloaded";
            let _ = self.app_handle.emit(
                "model-state-changed",
                ModelStateEvent {
                    event_type: "loading_failed".to_string(),
                    model_id: Some(model_id.to_string()),
                    model_name: Some(model_info.name.clone()),
                    error: Some(error_msg.to_string()),
                },
            );
            return Err(anyhow::anyhow!(error_msg));
        }

        let model_path = if matches!(
            model_info.engine_type,
            EngineType::Sarvam | EngineType::SmallestPulse
        ) {
            // Online engines don't use a local model file
            PathBuf::new()
        } else {
            self.model_manager.get_model_path(model_id)?
        };

        // Create appropriate engine based on model type
        let loaded_engine = match model_info.engine_type {
            EngineType::Sarvam => LoadedEngine::Sarvam,
            EngineType::SmallestPulse => LoadedEngine::SmallestPulse,
            EngineType::Whisper => {
                let mut engine = WhisperEngine::new();
                engine.load_model(&model_path).map_err(|e| {
                    let error_msg = format!("Failed to load whisper model {}: {}", model_id, e);
                    let _ = self.app_handle.emit(
                        "model-state-changed",
                        ModelStateEvent {
                            event_type: "loading_failed".to_string(),
                            model_id: Some(model_id.to_string()),
                            model_name: Some(model_info.name.clone()),
                            error: Some(error_msg.clone()),
                        },
                    );
                    anyhow::anyhow!(error_msg)
                })?;
                LoadedEngine::Whisper(engine)
            }
            EngineType::Parakeet => {
                let mut engine = ParakeetEngine::new();
                engine
                    .load_model_with_params(&model_path, ParakeetModelParams::int8())
                    .map_err(|e| {
                        let error_msg =
                            format!("Failed to load parakeet model {}: {}", model_id, e);
                        let _ = self.app_handle.emit(
                            "model-state-changed",
                            ModelStateEvent {
                                event_type: "loading_failed".to_string(),
                                model_id: Some(model_id.to_string()),
                                model_name: Some(model_info.name.clone()),
                                error: Some(error_msg.clone()),
                            },
                        );
                        anyhow::anyhow!(error_msg)
                    })?;
                LoadedEngine::Parakeet(engine)
            }
            EngineType::Moonshine => {
                let mut engine = MoonshineEngine::new();
                engine
                    .load_model_with_params(
                        &model_path,
                        MoonshineModelParams::variant(ModelVariant::Base),
                    )
                    .map_err(|e| {
                        let error_msg =
                            format!("Failed to load moonshine model {}: {}", model_id, e);
                        let _ = self.app_handle.emit(
                            "model-state-changed",
                            ModelStateEvent {
                                event_type: "loading_failed".to_string(),
                                model_id: Some(model_id.to_string()),
                                model_name: Some(model_info.name.clone()),
                                error: Some(error_msg.clone()),
                            },
                        );
                        anyhow::anyhow!(error_msg)
                    })?;
                LoadedEngine::Moonshine(engine)
            }
        };

        // Update the current engine and model ID
        {
            let mut engine = self.engine.lock().unwrap();
            *engine = Some(loaded_engine);
        }
        {
            let mut current_model = self.current_model_id.lock().unwrap();
            *current_model = Some(model_id.to_string());
        }

        // Emit loading completed event
        let _ = self.app_handle.emit(
            "model-state-changed",
            ModelStateEvent {
                event_type: "loading_completed".to_string(),
                model_id: Some(model_id.to_string()),
                model_name: Some(model_info.name.clone()),
                error: None,
            },
        );

        let load_duration = load_start.elapsed();
        debug!(
            "Successfully loaded transcription model: {} (took {}ms)",
            model_id,
            load_duration.as_millis()
        );
        Ok(())
    }

    /// Kicks off the model loading in a background thread if it's not already loaded
    pub fn initiate_model_load(&self) {
        let mut is_loading = self.is_loading.lock().unwrap();
        if *is_loading || self.is_model_loaded() {
            return;
        }

        *is_loading = true;
        let self_clone = self.clone();
        thread::spawn(move || {
            let settings = get_settings(&self_clone.app_handle);
            if let Err(e) = self_clone.load_model(&settings.selected_model) {
                error!("Failed to load model: {}", e);
            }
            let mut is_loading = self_clone.is_loading.lock().unwrap();
            *is_loading = false;
            self_clone.loading_condvar.notify_all();
        });
    }

    pub fn get_current_model(&self) -> Option<String> {
        let current_model = self.current_model_id.lock().unwrap();
        current_model.clone()
    }

    pub fn transcribe(&self, audio: Vec<f32>) -> Result<String> {
        // Update last activity timestamp
        self.last_activity.store(
            SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .unwrap()
                .as_millis() as u64,
            Ordering::Relaxed,
        );

        let st = std::time::Instant::now();

        debug!("Audio vector length: {}", audio.len());

        if audio.is_empty() {
            debug!("Empty audio vector");
            self.maybe_unload_immediately("empty audio");
            return Ok(String::new());
        }

        // Check if model is loaded, if not try to load it
        {
            // If the model is loading, wait for it to complete.
            let mut is_loading = self.is_loading.lock().unwrap();
            while *is_loading {
                is_loading = self.loading_condvar.wait(is_loading).unwrap();
            }

            let engine_guard = self.engine.lock().unwrap();
            if engine_guard.is_none() {
                return Err(anyhow::anyhow!("Model is not loaded for transcription."));
            }
        }

        // Get current settings for configuration
        let settings = get_settings(&self.app_handle);

        // Perform transcription with the appropriate engine
        let result = {
            let mut engine_guard = self.engine.lock().unwrap();
            let engine = engine_guard.as_mut().ok_or_else(|| {
                anyhow::anyhow!(
                    "Model failed to load after auto-load attempt. Please check your model settings."
                )
            })?;

            match engine {
                LoadedEngine::Whisper(whisper_engine) => {
                    // Normalize language code for Whisper
                    // Convert zh-Hans and zh-Hant to zh since Whisper uses ISO 639-1 codes
                    let whisper_language = if settings.selected_language == "auto" {
                        None
                    } else {
                        let normalized = if settings.selected_language == "zh-Hans"
                            || settings.selected_language == "zh-Hant"
                        {
                            "zh".to_string()
                        } else {
                            settings.selected_language.clone()
                        };
                        Some(normalized)
                    };

                    let params = WhisperInferenceParams {
                        language: whisper_language,
                        translate: settings.translate_to_english,
                        ..Default::default()
                    };

                    whisper_engine
                        .transcribe_samples(audio, Some(params))
                        .map_err(|e| anyhow::anyhow!("Whisper transcription failed: {}", e))?
                        .text
                }
                LoadedEngine::Parakeet(parakeet_engine) => {
                    let params = ParakeetInferenceParams {
                        timestamp_granularity: TimestampGranularity::Segment,
                        ..Default::default()
                    };
                    parakeet_engine
                        .transcribe_samples(audio, Some(params))
                        .map_err(|e| anyhow::anyhow!("Parakeet transcription failed: {}", e))?
                        .text
                }
                LoadedEngine::Moonshine(moonshine_engine) => moonshine_engine
                    .transcribe_samples(audio, None)
                    .map_err(|e| anyhow::anyhow!("Moonshine transcription failed: {}", e))?
                    .text,
                LoadedEngine::Sarvam => {
                    let lang_code = match settings.selected_language.as_str() {
                        "Hindi" | "hi" => Some("hi-IN"),
                        "Tamil" | "ta" => Some("ta-IN"),
                        "Telugu" | "te" => Some("te-IN"),
                        "Malayalam" | "ml" => Some("ml-IN"),
                        "Kannada" | "kn" => Some("kn-IN"),
                        "Marathi" | "mr" => Some("mr-IN"),
                        "Gujarati" | "gu" => Some("gu-IN"),
                        "Bengali" | "bn" => Some("bn-IN"),
                        "Odia" | "or" => Some("od-IN"),
                        "Punjabi" | "pa" => Some("pa-IN"),
                        "English" | "en" => Some("en-IN"),
                        _ => None,
                    };

                    self.transcribe_sarvam(audio, &settings.sarvam_api_key, lang_code)?
                }
                LoadedEngine::SmallestPulse => {
                    return Err(anyhow::anyhow!(
                        "Smallest Pulse STT is streaming-only. Start a recording session to transcribe."
                    ));
                }
            }
        };

        // Apply word correction if custom words are configured
        let corrected_result = if !settings.custom_words.is_empty() {
            apply_custom_words(
                &result,
                &settings.custom_words,
                settings.word_correction_threshold,
            )
        } else {
            result
        };

        // Filter out filler words and hallucinations
        let filtered_result = filter_transcription_output(&corrected_result);

        let et = std::time::Instant::now();
        let translation_note = if settings.translate_to_english {
            " (translated)"
        } else {
            ""
        };
        info!(
            "Transcription completed in {}ms{}",
            (et - st).as_millis(),
            translation_note
        );

        let final_result = filtered_result;

        if final_result.is_empty() {
            info!("Transcription result is empty");
        } else {
            info!("Transcription result: {}", final_result);
        }

        self.maybe_unload_immediately("transcription");

        Ok(final_result)
    }

    pub fn is_smallest_model(&self, model_id: &str) -> bool {
        self.model_manager
            .get_model_info(model_id)
            .map(|info| info.engine_type == EngineType::SmallestPulse)
            .unwrap_or(false)
    }

    pub fn start_smallest_streaming(&self) -> Result<()> {
        let mut stream_guard = self.smallest_stream.lock().unwrap();
        if let Some(stream) = stream_guard.take() {
            stream.abort();
        }

        let settings = get_settings(&self.app_handle);
        let mut api_key = settings.smallest_api_key.trim().to_string();
        if api_key.is_empty() {
            api_key = std::env::var("SMALLEST_API_KEY").unwrap_or_default();
        }

        if api_key.trim().is_empty() {
            return Err(anyhow::anyhow!(
                "Smallest API key is missing. Add it in Settings."
            ));
        }

        let stream = SmallestStream::start(api_key)?;
        *stream_guard = Some(stream);
        Ok(())
    }

    pub fn push_smallest_audio_frame(&self, frame: Vec<f32>) {
        let mut samples = Vec::with_capacity(frame.len());
        for sample in frame {
            let clamped = sample.max(-1.0).min(1.0);
            let scaled = (clamped * i16::MAX as f32) as i16;
            samples.push(scaled);
        }

        if let Some(stream) = self.smallest_stream.lock().unwrap().as_ref() {
            stream.try_send_audio(samples);
        }
    }

    pub async fn finish_smallest_streaming(&self, samples: Vec<f32>) -> Result<String> {
        let stream = { self.smallest_stream.lock().unwrap().take() };
        let Some(stream) = stream else {
            return Err(anyhow::anyhow!("Smallest stream not initialized"));
        };

        let result = stream.finalize().await?;
        self.maybe_unload_immediately("smallest streaming");
        if result.trim().is_empty() {
            log::warn!("Smallest returned empty transcript, falling back to POST");
            return self.transcribe_smallest_post(samples).await;
        }
        Ok(result)
    }

    async fn transcribe_smallest_post(&self, audio: Vec<f32>) -> Result<String> {
        let settings = get_settings(&self.app_handle);
        let mut api_key = settings.smallest_api_key.trim().to_string();
        if api_key.is_empty() {
            api_key = std::env::var("SMALLEST_API_KEY").unwrap_or_default();
        }
        if api_key.trim().is_empty() {
            return Err(anyhow::anyhow!(
                "Smallest API key is missing. Add it in Settings."
            ));
        }

        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: 16000,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };

        let mut cursor = Cursor::new(Vec::new());
        {
            let mut writer = hound::WavWriter::new(&mut cursor, spec)?;
            for sample in audio {
                let clamped = sample.max(-1.0).min(1.0);
                writer.write_sample((clamped * i16::MAX as f32) as i16)?;
            }
            writer.finalize()?;
        }
        let wav_data = cursor.into_inner();

        let language = if settings.selected_language == "auto" {
            "multi".to_string()
        } else {
            settings.selected_language.clone()
        };

        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(120))
            .build()?;

        let res = client
            .post("https://waves-api.smallest.ai/api/v1/pulse/get_text")
            .query(&[("model", "pulse"), ("language", &language)])
            .header("Authorization", format!("Bearer {}", api_key))
            .header(CONTENT_TYPE, "audio/wav")
            .body(wav_data)
            .send()
            .await?;

        let status = res.status();
        let text = res.text().await?;
        if !status.is_success() {
            return Err(anyhow::anyhow!(
                "Smallest POST error: {} - {}",
                status,
                text
            ));
        }

        let parsed: SmallestTranscriptionResponse = serde_json::from_str(&text)?;
        if parsed.transcription.trim().is_empty() {
            return Err(anyhow::anyhow!("Smallest returned empty transcript"));
        }
        Ok(parsed.transcription)
    }

    pub fn cancel_smallest_streaming(&self) {
        if let Some(stream) = self.smallest_stream.lock().unwrap().take() {
            stream.abort();
        }
    }

    fn transcribe_sarvam(
        &self,
        audio: Vec<f32>,
        api_key: &str,
        language_code: Option<&str>,
    ) -> Result<String> {
        let api_key = api_key.trim();
        if api_key.is_empty() {
            return Err(anyhow::anyhow!(
                "Sarvam API key is missing. Add it in Settings."
            ));
        }

        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: 16000,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };

        let mut cursor = Cursor::new(Vec::new());
        {
            let mut writer = hound::WavWriter::new(&mut cursor, spec)?;
            for sample in audio {
                let amplitude = i16::MAX as f32;
                writer.write_sample((sample * amplitude) as i16)?;
            }
            writer.finalize()?;
        }
        let wav_data = cursor.into_inner();

        let api_key = api_key.to_string();
        let language_code = language_code
            .map(|s| s.to_string())
            .unwrap_or_else(|| "unknown".to_string());

        let result = std::thread::spawn(move || {
            let part = multipart::Part::bytes(wav_data)
                .file_name("audio.wav")
                .mime_str("audio/wav")?;

            let form = multipart::Form::new()
                .part("file", part)
                .text("model", "saaras:v3")
                .text("language_code", language_code);

            debug!("Sarvam: Building reqwest client");
            let client = reqwest::Client::builder()
                .timeout(Duration::from_secs(60))
                .build()?;

            debug!("Sarvam: Starting API request to https://api.sarvam.ai/speech-to-text");
            let response_text = tauri::async_runtime::block_on(async move {
                let res = client
                    .post("https://api.sarvam.ai/speech-to-text")
                    .header("api-subscription-key", api_key)
                    .multipart(form)
                    .send()
                    .await?;

                let status = res.status();
                debug!("Sarvam: API Response Status: {}", status);

                if !status.is_success() {
                    let error_text = res
                        .text()
                        .await
                        .unwrap_or_else(|_| "Failed to read error body".to_string());
                    error!("Sarvam: API Error Body: {}", error_text);
                    return Err(anyhow::anyhow!(
                        "Sarvam API error: {} - {}",
                        status,
                        error_text
                    ));
                }

                let text = res.text().await?;
                debug!("Sarvam: API Success Body: {}", text);
                Ok::<String, anyhow::Error>(text)
            })?;

            Ok::<String, anyhow::Error>(response_text)
        })
        .join();

        match result {
            Ok(inner_result) => match inner_result {
                Ok(response_text) => {
                    let json: Value = serde_json::from_str(&response_text)?;
                    if let Some(transcript) = json.get("transcript").and_then(|v| v.as_str()) {
                        debug!("Sarvam: Extracted transcript: {:.50}...", transcript);
                        Ok(transcript.to_string())
                    } else {
                        error!("Sarvam: JSON missing 'transcript' field: {:?}", json);
                        Err(anyhow::anyhow!(
                            "Sarvam API response missing transcript field"
                        ))
                    }
                }
                Err(e) => {
                    error!("Sarvam: Request failed: {:?}", e);
                    Err(e)
                }
            },
            Err(_) => {
                error!("Sarvam: Transcription thread panicked");
                Err(anyhow::anyhow!("Transcription thread panicked"))
            }
        }
    }

}

impl Drop for TranscriptionManager {
    fn drop(&mut self) {
        debug!("Shutting down TranscriptionManager");

        // Signal the watcher thread to shutdown
        self.shutdown_signal.store(true, Ordering::Relaxed);

        self.cancel_smallest_streaming();

        // Wait for the thread to finish gracefully
        if let Some(handle) = self.watcher_handle.lock().unwrap().take() {
            if let Err(e) = handle.join() {
                warn!("Failed to join idle watcher thread: {:?}", e);
            } else {
                debug!("Idle watcher thread joined successfully");
            }
        }
    }
}
