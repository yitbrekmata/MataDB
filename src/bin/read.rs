use clap::Parser;
use std::io::{BufRead, BufReader, Read, Write, Result, Error, ErrorKind};
use std::fs::{File, OpenOptions};
use mdb::read::read_db; 

#[derive(Parser, Debug)]
#[command(version, about, long_about = None)]
struct ReadArgs {
    /// Number of times to greet
    #[arg(short, long)]
    key: u64
}


fn main() {
    let args = ReadArgs::parse();
    let mut disk = OpenOptions::new().read(true).open("db.txt").unwrap(); 
    read_db(args.key, &mut disk);
}