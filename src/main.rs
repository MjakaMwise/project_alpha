use std::{
    env,
    net::{IpAddr, SocketAddr},
    path::{Path, PathBuf},
    process::ExitCode,
};

const HELP: &str = "customize                      starts the shop
customize reset-link <email>   makes a link with which this account gets a new password
customize backup <folder>      copies the data into a new folder, also while the shop is running";

#[tokio::main]
async fn main() -> ExitCode {
    match start().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(cause) => {
            eprintln!("{cause}");
            ExitCode::FAILURE
        }
    }
}

async fn start() -> Result<(), Box<dyn std::error::Error>> {
    dotenvy::dotenv().ok();
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    // Only this machine can reach the shop, unless CUSTOMIZE_HOST opens it, as in the Dockerfile.
    let host: IpAddr = env::var("CUSTOMIZE_HOST").unwrap_or_else(|_| "127.0.0.1".into()).parse()?;
    let port: u16 = env::var("PORT").unwrap_or_else(|_| "4173".into()).parse()?;
    // CUSTOMIZE_DATA picks another data folder (database, uploads). Default: ./data
    let data = env::var("CUSTOMIZE_DATA").map(PathBuf::from).unwrap_or_else(|_| root.join("data"));
    let settings = customize::Settings::from_env(root, data);
    let words: Vec<String> = env::args().skip(1).collect();
    match words.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        [] => customize::run(settings, SocketAddr::new(host, port)).await?,
        ["reset-link", email] => println!("Open this link within 24 hours:\n{}", customize::reset_link(settings, email)?),
        ["backup", folder] => {
            customize::backup(settings, Path::new(folder))?;
            println!("Copied to {folder}");
        }
        _ => println!("{HELP}"),
    }
    Ok(())
}
