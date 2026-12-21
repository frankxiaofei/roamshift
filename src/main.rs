use anyhow::{Result, bail};
use roamshift::{directory::Request, router::Query};
use std::io;

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let mode = args.next();
    let input = io::stdin().lock();
    let decision = match (mode.as_deref(), args.next()) {
        (Some("decide"), None) => serde_json::from_reader::<_, Query>(input)?.decide()?,
        (Some("decide-live"), None) => serde_json::from_reader::<_, Request>(input)?.decide()?,
        (Some("--help" | "-h"), None) => {
            println!(
                "roamshift decide | decide-live\nRead one JSON request from stdin and write a placement decision to stdout."
            );
            return Ok(());
        }
        _ => bail!("expected: roamshift decide | decide-live"),
    };
    println!("{}", serde_json::to_string(&decision)?);
    Ok(())
}
