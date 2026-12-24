use mdb::write::write_db; 
use std::io::{Read, Write, Error, Result, ErrorKind};
use std::fs::{File, OpenOptions};
use std::time::{Instant, Duration};

fn main() {
    let mut disk = OpenOptions::new()
        .write(true)
        .append(true)
        .open("db.txt").unwrap();

    let mut timestamps = Vec::new(); 
    for i in 0..5000{
        let s = Instant::now(); 
        write_db(i, i + 1, &mut disk); 
        timestamps.push(s.elapsed());
    }

    let total: Duration = timestamps.iter().sum(); 
    let avg = total / timestamps.len() as u32;

    println!("Average Write Latency = {:?}", avg); 
}
