use std::sync::Mutex;
use std::time::Instant;

use crate::config::OnnxModelFiles;

pub struct AsrEngine {
    recognizer: Mutex<sherpa_onnx::OfflineRecognizer>,
}

// OfflineRecognizer is only accessed behind a Mutex
unsafe impl Send for AsrEngine {}
unsafe impl Sync for AsrEngine {}

impl AsrEngine {
    pub fn load(files: &OnnxModelFiles) -> Result<Self, String> {
        let t0 = Instant::now();
        let mut config = sherpa_onnx::OfflineRecognizerConfig::default();
        match files {
            OnnxModelFiles::Ctc { model, tokens } => {
                config.model_config.nemo_ctc.model =
                    Some(model.to_string_lossy().into_owned());
                config.model_config.tokens = Some(tokens.to_string_lossy().into_owned());
            }
            OnnxModelFiles::Transducer {
                encoder,
                decoder,
                joiner,
                tokens,
            } => {
                config.model_config.transducer.encoder =
                    Some(encoder.to_string_lossy().into_owned());
                config.model_config.transducer.decoder =
                    Some(decoder.to_string_lossy().into_owned());
                config.model_config.transducer.joiner =
                    Some(joiner.to_string_lossy().into_owned());
                config.model_config.model_type = Some("nemo_transducer".to_string());
                config.model_config.tokens = Some(tokens.to_string_lossy().into_owned());
                config.feat_config.feature_dim = 64;
            }
        }
        config.model_config.num_threads = 4;
        config.model_config.provider = Some("cpu".to_string());

        let recognizer = sherpa_onnx::OfflineRecognizer::create(&config)
            .ok_or_else(|| format!("Failed to create OfflineRecognizer for {:?}", files))?;

        log::info!("GigaAM ONNX loaded in {} ms", t0.elapsed().as_millis());
        Ok(Self {
            recognizer: Mutex::new(recognizer),
        })
    }

    pub fn transcribe(&self, samples: &[f32], sample_rate: u32) -> String {
        let t0 = Instant::now();
        let rec = self.recognizer.lock().unwrap();
        let stream = rec.create_stream();
        stream.accept_waveform(sample_rate as i32, samples);
        rec.decode(&stream);
        let text = stream
            .get_result()
            .map(|r| r.text.trim().to_string())
            .unwrap_or_default();
        log::info!(
            "ASR {:.2}s audio -> {} ms | raw={:?}",
            samples.len() as f64 / sample_rate as f64,
            t0.elapsed().as_millis(),
            text
        );
        text
    }
}
