//! Desk control for a Voice Preview Edition.

#[tokio::main]
async fn main() {
    if let Err(error) = speech_to_grok::execute().await {
        eprintln!("speech-to-grok: {error}");
        std::process::exit(1);
    }
}
