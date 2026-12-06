use std::env;
use std::time::Instant;
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};

fn current_ram_mb() -> f64 {
    let mut sys = System::new();
    let pid = Pid::from_u32(std::process::id());
    sys.refresh_processes_specifics(
        ProcessesToUpdate::Some(&[pid]),
        true,
        ProcessRefreshKind::nothing().with_memory(),
    );
    sys.process(pid)
        .map(|p| p.memory() as f64 / (1024.0 * 1024.0))
        .unwrap_or(0.0)
}

fn read_wav_16k_mono(path: &str) -> Result<(Vec<f32>, u32), Box<dyn std::error::Error>> {
    let mut reader = hound::WavReader::open(path)?;
    let spec = reader.spec();
    let samples: Vec<f32> = match spec.sample_format {
        hound::SampleFormat::Int => {
            let max_val = (1i64 << (spec.bits_per_sample - 1)) as f32;
            reader
                .samples::<i32>()
                .map(|s| s.unwrap_or(0) as f32 / max_val)
                .collect()
        }
        hound::SampleFormat::Float => reader.samples::<f32>().map(|s| s.unwrap_or(0.0)).collect(),
    };
    let mono = if spec.channels > 1 {
        let ch = spec.channels as usize;
        samples
            .chunks(ch)
            .map(|frame| frame.iter().sum::<f32>() / ch as f32)
            .collect()
    } else {
        samples
    };
    Ok((mono, spec.sample_rate))
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = env::args().collect();
    if args.len() < 4 {
        eprintln!("Usage: voicetype-rust-poc <model.onnx> <tokens.txt> <audio.wav>");
        std::process::exit(1);
    }
    let model_path = &args[1];
    let tokens_path = &args[2];
    let wav_path = &args[3];

    println!("RAM before model load: {:.1} MB", current_ram_mb());

    let t_load = Instant::now();
    let mut config = sherpa_onnx::OfflineRecognizerConfig::default();
    config.model_config.nemo_ctc.model = Some(model_path.clone());
    config.model_config.tokens = Some(tokens_path.clone());
    config.model_config.num_threads = 4;
    config.model_config.provider = Some("cpu".to_string());

    let recognizer = sherpa_onnx::OfflineRecognizer::create(&config)
        .ok_or("Failed to create OfflineRecognizer")?;
    let load_ms = t_load.elapsed().as_millis();
    println!(
        "Model loaded in {} ms | RAM after load: {:.1} MB",
        load_ms,
        current_ram_mb()
    );

    let (samples, sample_rate) = read_wav_16k_mono(wav_path)?;
    let audio_sec = samples.len() as f64 / sample_rate as f64;
    println!("Audio: {:.2} s ({} Hz)", audio_sec, sample_rate);

    let t_asr = Instant::now();
    let stream = recognizer.create_stream();
    stream.accept_waveform(sample_rate as i32, &samples);
    recognizer.decode(&stream);
    let result = stream.get_result().ok_or("Empty recognition result")?;
    let asr_ms = t_asr.elapsed().as_millis();

    println!(
        "Transcribed in {} ms (RTF: {:.3}) | Peak RAM: {:.1} MB",
        asr_ms,
        (asr_ms as f64 / 1000.0) / audio_sec.max(0.001),
        current_ram_mb()
    );
    println!("--- TEXT ---");
    println!("{}", result.text.trim());
    Ok(())
}
