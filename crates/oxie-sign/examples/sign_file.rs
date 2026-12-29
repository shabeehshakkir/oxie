//! `sign_file in.pdf cert.p12 password-file out.pdf`: sign a file and print what a check says.

use std::fs;

use oxie_sign::{SignRequest, check, import_identity, sign};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [input, cert, password, output] = args.as_slice() else {
        eprintln!("usage: sign_file in.pdf cert.p12 password-file out.pdf");
        std::process::exit(2);
    };
    let password = fs::read_to_string(password).expect("password file");
    let me = import_identity(&fs::read(cert).expect("certificate"), password.trim()).expect("import");
    let request = SignRequest { name: me.name.clone(), signed_at: 1_790_000_000, ..Default::default() };
    let signed = sign(&fs::read(input).expect("input"), &request, &me).expect("sign");
    fs::write(output, &signed).expect("output");
    println!("{:#?}", check(&signed));
}
