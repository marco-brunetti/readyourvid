//! Thin CLI entry point: parse arguments, run the pipeline or the local server, map errors to
//! exit codes.

use std::net::{IpAddr, SocketAddr};
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use readyourvid::{Error, OutputFormat, RunOptions};

#[derive(Debug, Parser)]
#[command(
    name = "readyourvid",
    version,
    about = "Turn a YouTube video into a grounded Markdown article."
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,

    /// YouTube URL or 11-character video ID
    #[arg(value_name = "URL")]
    url: Option<String>,

    /// Article language override: a caption code or destination language, for example `--lang de`
    #[arg(long, value_name = "CODE")]
    lang: Option<String>,

    /// Ignore cached artifacts and fetch again
    #[arg(long)]
    refresh: bool,

    /// Model id to use for this run; wins over the configured default
    #[arg(long, value_name = "ID")]
    model: Option<String>,

    /// Extra argument passed to yt-dlp verbatim, before the URL (repeatable)
    #[arg(long = "yt-dlp-arg", value_name = "ARG", allow_hyphen_values = true)]
    yt_dlp_args: Vec<String>,

    /// Print structured JSON instead of Markdown
    #[arg(long)]
    json: bool,

    /// Config file to use, instead of ./readyourvid.toml or ~/.readyourvid/config.toml
    #[arg(long, global = true, value_name = "PATH")]
    config: Option<std::path::PathBuf>,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Serve the article in a browser
    Serve {
        /// Address to bind; the default keeps it private to this machine
        #[arg(long, value_name = "ADDR", default_value_t = readyourvid::web::DEFAULT_HOST)]
        host: IpAddr,

        /// Port to listen on
        #[arg(long, value_name = "PORT", default_value_t = readyourvid::web::DEFAULT_PORT)]
        port: u16,

        /// Model id to use for every run; wins over the configured default
        #[arg(long, value_name = "ID")]
        model: Option<String>,
    },

    /// List the models offered by the configured endpoint
    Models,
}

fn main() -> ExitCode {
    let mut cli = Cli::parse();

    if let Some(command) = cli.command.take() {
        return match command {
            Command::Serve { host, port, model } => {
                serve(host, port, cli.config, model.or(cli.model))
            }
            Command::Models => models(cli.config),
        };
    }

    let Some(url) = cli.url.take() else {
        eprintln!("readyourvid: a YouTube URL or video ID is required");
        return ExitCode::from(2);
    };

    let options = RunOptions {
        video_input: url,
        language: cli.lang,
        refresh: cli.refresh,
        extra_yt_dlp_args: cli.yt_dlp_args,
        output_format: if cli.json {
            OutputFormat::Json
        } else {
            OutputFormat::Markdown
        },
        config_path: cli.config,
        model: cli.model,
        cancel: None,
    };

    let runtime = match tokio::runtime::Runtime::new() {
        Ok(runtime) => runtime,
        Err(source) => {
            eprintln!("readyourvid: could not start the async runtime: {source}");
            return ExitCode::FAILURE;
        }
    };

    match runtime.block_on(readyourvid::run_async(options)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => report(error),
    }
}

fn serve(
    host: IpAddr,
    port: u16,
    config: Option<std::path::PathBuf>,
    model: Option<String>,
) -> ExitCode {
    let runtime = match tokio::runtime::Runtime::new() {
        Ok(runtime) => runtime,
        Err(source) => {
            eprintln!("readyourvid: could not start the async runtime: {source}");
            return ExitCode::FAILURE;
        }
    };

    match runtime.block_on(readyourvid::web::serve_async(host, port, config, model)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            let address = SocketAddr::new(host, port);
            eprintln!("readyourvid: could not serve on http://{address}/: {error}");
            ExitCode::FAILURE
        }
    }
}

fn models(config: Option<std::path::PathBuf>) -> ExitCode {
    let runtime = match tokio::runtime::Runtime::new() {
        Ok(runtime) => runtime,
        Err(source) => {
            eprintln!("readyourvid: could not start the async runtime: {source}");
            return ExitCode::FAILURE;
        }
    };

    match runtime.block_on(readyourvid::run_models_async(config)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => report(error),
    }
}

fn report(error: Error) -> ExitCode {
    eprintln!("readyourvid: {error}");
    ExitCode::FAILURE
}
