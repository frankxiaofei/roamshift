use anyhow::{Result, bail};
use roamshift_protocol::validate::parse_and_validate;
use std::io::{self, Read};

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    match (args.next().as_deref(), args.next()) {
        (Some("validate"), Some(kind)) if args.next().is_none() => {
            let mut raw = String::new();
            io::stdin().read_to_string(&mut raw)?;
            match parse_and_validate(&kind, &raw) {
                Ok(value) => {
                    println!("{}", serde_json::to_string(&value)?);
                    Ok(())
                }
                Err(error) => {
                    eprintln!("{}", serde_json::to_string(&error)?);
                    std::process::exit(2);
                }
            }
        }
        (Some("--help" | "-h"), None) => {
            println!("roamshift-protocol validate <kind>");
            Ok(())
        }
        _ => bail!("expected: roamshift-protocol validate <kind>"),
    }
}
