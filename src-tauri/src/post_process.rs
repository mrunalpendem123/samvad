use crate::settings::{AppSettings, APPLE_INTELLIGENCE_PROVIDER_ID};
use log::{debug, error};

fn strip_invisible(text: &str) -> String {
    text.replace('\u{200B}', "") // Zero-Width Space
        .replace('\u{200C}', "") // Zero-Width Non-Joiner
        .replace('\u{200D}', "") // Zero-Width Joiner
        .replace('\u{FEFF}', "") // Byte Order Mark / Zero-Width No-Break Space
}

pub async fn process_text(settings: &AppSettings, input: &str) -> Result<String, String> {
    let provider = settings
        .active_post_process_provider()
        .cloned()
        .ok_or_else(|| "Post processing provider is not configured".to_string())?;

    let model = settings
        .post_process_models
        .get(&provider.id)
        .cloned()
        .unwrap_or_default();

    if model.trim().is_empty() {
        return Err(format!(
            "Model is required for provider '{}'",
            provider.label
        ));
    }

    let selected_prompt_id = settings
        .post_process_selected_prompt_id
        .clone()
        .unwrap_or_else(|| "default_prompt_enhancer".to_string());

    let prompt = settings
        .post_process_prompts
        .iter()
        .find(|prompt| prompt.id == selected_prompt_id)
        .or_else(|| {
            settings
                .post_process_prompts
                .iter()
                .find(|prompt| prompt.id == "default_prompt_enhancer")
        })
        .map(|prompt| prompt.prompt.clone())
        .ok_or_else(|| "Post processing prompt is not configured".to_string())?;

    if prompt.trim().is_empty() {
        return Err("Post processing prompt is empty".to_string());
    }

    let processed_prompt = prompt.replace("${output}", input);
    debug!("Processed prompt length: {} chars", processed_prompt.len());

    if provider.id == APPLE_INTELLIGENCE_PROVIDER_ID {
        #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
        {
            if !crate::apple_intelligence::check_apple_intelligence_availability() {
                return Err("Apple Intelligence is not available on this device.".to_string());
            }

            let token_limit = model.trim().parse::<i32>().unwrap_or(0);
            return match crate::apple_intelligence::process_text(&processed_prompt, token_limit) {
                Ok(result) => {
                    let sanitized = strip_invisible(&result);
                    if sanitized.trim().is_empty() {
                        Err("Apple Intelligence returned an empty response".to_string())
                    } else {
                        Ok(sanitized)
                    }
                }
                Err(err) => {
                    error!("Apple Intelligence post-processing failed: {}", err);
                    Err(format!("Apple Intelligence failed: {}", err))
                }
            };
        }

        #[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
        {
            return Err(
                "Apple Intelligence is only available on Apple silicon Macs running macOS 15 or later."
                    .to_string(),
            );
        }
    }

    let api_key = settings
        .post_process_api_keys
        .get(&provider.id)
        .cloned()
        .unwrap_or_default();

    if api_key.trim().is_empty() && provider.id != "custom" {
        return Err(format!(
            "API key is required for provider '{}'",
            provider.label
        ));
    }

    match crate::llm_client::send_chat_completion(&provider, api_key, &model, processed_prompt)
        .await
    {
        Ok(Some(content)) => {
            let sanitized = strip_invisible(&content);
            if sanitized.trim().is_empty() {
                Err("Provider returned an empty response".to_string())
            } else {
                Ok(sanitized)
            }
        }
        Ok(_) => Err("Provider returned an empty response".to_string()),
        Err(err) => Err(err),
    }
}
