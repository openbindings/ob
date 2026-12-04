use std::{
    io::{BufRead, BufReader, Read},
    net::TcpStream,
    time::Duration,
};

#[derive(Debug)]
pub(crate) struct Request {
    pub(crate) line: String,
    pub(crate) fields: Vec<(String, String)>,
    pub(crate) body: Vec<u8>,
}

impl Request {
    pub(crate) fn read(stream: &TcpStream) -> Self {
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut reader = BufReader::new(stream);
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        let mut fields = Vec::new();
        loop {
            let mut field = String::new();
            let size = reader.read_line(&mut field).unwrap();
            if size == 0 || field == "\r\n" {
                break;
            }
            let (name, value) = field.split_once(':').unwrap();
            fields.push((name.to_ascii_lowercase(), value.trim().to_owned()));
        }
        let mut request = Self {
            line: line.trim_end().to_owned(),
            fields,
            body: vec![],
        };
        let len = request
            .field("content-length")
            .map_or(0, |v| v.parse().unwrap());
        request.body.resize(len, 0);
        reader.read_exact(&mut request.body).unwrap();
        request
    }

    pub(crate) fn field(&self, name: &str) -> Option<&str> {
        self.fields
            .iter()
            .find(|(field, _)| field == name)
            .map(|(_, value)| value.as_str())
    }
}
