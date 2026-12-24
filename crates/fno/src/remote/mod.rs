//! `fno config remote`: set up, check and take down remote reach to this
//! machine, and pair the devices that use it (ruling D4065 seats the
//! commands here). The listener itself is `fno mux serve --gateway`; the
//! device store, grants and audit trail are `fno_agent::remote`.

pub mod devices;
pub mod enable;
pub mod state;
pub mod tailnet;

use std::ffi::OsString;

use clap::{Parser, Subcommand};
use fno_agent::paths::AgentsHome;

#[derive(Parser)]
#[command(
    name = "fno config remote",
    bin_name = "fno config remote",
    about = "Reach this machine from a paired device on your tailnet."
)]
struct Cli {
    #[command(subcommand)]
    command: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Install the gateway, put it on the tailnet and check it. A second
    /// run repairs what broke.
    Enable {
        /// Take the gateway and its route away. Paired devices stay listed.
        #[arg(long)]
        off: bool,
        #[arg(long, short = 'J')]
        json: bool,
    },
    /// Whether a paired device can reach this machine, and what to fix.
    Status {
        #[arg(long, short = 'J')]
        json: bool,
    },
    /// Show a one-time pairing code for a device to scan. Needs a terminal:
    /// the code is a secret.
    Pair(devices::PairArgs),
    /// List paired devices and what each may do.
    Devices {
        #[arg(long, short = 'J')]
        json: bool,
    },
    /// Revoke a device by id. Its open sessions end within seconds and its
    /// key is never accepted again.
    Revoke { id: String },
    /// The projects the status-fanout supervisor ticks.
    #[command(disable_help_flag = true)]
    Sinks {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        rest: Vec<OsString>,
    },
}

/// `fno config remote <command>`; the process exit code.
pub fn run(args: &[OsString]) -> i32 {
    if matches!(args, [command, flag] if command == "help" && (flag == "--help" || flag == "-h")) {
        println!("Usage: fno config remote help [COMMAND]...\n\nPrint help for a command.");
        return 0;
    }
    let argv = std::iter::once(OsString::from("remote")).chain(args.iter().cloned());
    let cli = match Cli::try_parse_from(argv) {
        Ok(cli) => cli,
        Err(e) => {
            if let Err(io) = e.print() {
                eprintln!("fno config remote: {io}");
            }
            return e.exit_code();
        }
    };
    let home = AgentsHome::from_env();
    let mut tailnet = tailnet::CliTailnet;
    match cli.command {
        Cmd::Enable { off, json } => {
            let mut gateway = enable::Launchd::new(&home);
            let mut sinks = enable::ConfigSinks;
            let report = if off {
                enable::disable(&mut tailnet, &mut gateway)
            } else {
                enable::enable(&mut tailnet, &mut gateway, &mut sinks)
            };
            state::print(&report, json)
        }
        Cmd::Status { json } => {
            let gateway = enable::Launchd::new(&home);
            state::print(&enable::status(&mut tailnet, &gateway), json)
        }
        Cmd::Pair(args) => devices::pair(&home, &mut tailnet, &args),
        Cmd::Devices { json } => devices::list(&home, json),
        Cmd::Revoke { id } => devices::revoke(&home, &id),
        Cmd::Sinks { rest } => crate::config_cli::leaves::run_status_sinks(&rest),
    }
}

#[cfg(feature = "web")]
pub(crate) mod phone_link;
