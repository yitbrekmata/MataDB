use clap::Parser;
use std::io::{Read, Write, Error, Result, ErrorKind};
use std::fs::{File, OpenOptions};
use mdb::write::write_db; 

/// Simple program to greet a person
#[derive(Parser, Debug)]
#[command(version, about, long_about = None)]
struct WriteArgs {
    /// Number of times to greet
    #[arg(short, long)]
    key: u64,

    #[arg(short, long)]
    value: u64
}


fn main() {
    let args = WriteArgs::parse();
    let mut disk = OpenOptions::new()
        .write(true)
        .append(true)
        .open("db.txt").unwrap();
    
    write_db(args.key, args.value, &mut disk);
}