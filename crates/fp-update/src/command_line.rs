use std::io;

pub(crate) fn encode(args: &[Vec<u16>]) -> io::Result<Vec<u16>> {
    let invalid = || io::Error::new(io::ErrorKind::InvalidInput, "invalid process arguments");
    let mut output = Vec::new();
    if args.is_empty() {
        return Err(invalid());
    }
    for (index, arg) in args.iter().enumerate() {
        if index != 0 {
            output.push(32);
        }
        output.push(34);
        let mut slashes = 0;
        for &unit in arg {
            if unit == 0 || output.len() + slashes > 32_766 {
                return Err(invalid());
            }
            if unit == 92 {
                slashes += 1;
                continue;
            }
            let count = if unit == 34 { slashes * 2 + 1 } else { slashes };
            if output.len() + count + 1 > 32_766 {
                return Err(invalid());
            }
            output.extend(std::iter::repeat_n(92, count));
            output.push(unit);
            slashes = 0;
        }
        if output.len() + slashes * 2 + 1 > 32_766 {
            return Err(invalid());
        }
        output.extend(std::iter::repeat_n(92, slashes * 2));
        output.push(34);
    }
    output.push(0);
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quotes_empty_unicode_embedded_quotes_and_trailing_slashes() {
        let args: Vec<Vec<u16>> = [
            r"C:\Program Files\FairPlay\fairplay.exe",
            "",
            "学生",
            "a\\\"b",
            "C:\\end\\",
        ]
        .into_iter()
        .map(|s| s.encode_utf16().collect())
        .collect();
        let encoded = encode(&args).unwrap();
        assert_eq!(
            String::from_utf16(&encoded[..encoded.len() - 1]).unwrap(),
            "\"C:\\Program Files\\FairPlay\\fairplay.exe\" \"\" \"学生\" \"a\\\\\\\"b\" \"C:\\end\\\\\""
        );
    }

    #[test]
    fn rejects_nul_empty_command_and_oversized_encoding() {
        assert!(encode(&[]).is_err());
        assert!(encode(&[vec![65, 0, 66]]).is_err());
        assert!(encode(&[vec![65; 32_765]]).is_err());
        assert!(encode(&[vec![92; 16_383]]).is_err());
        assert_eq!(encode(&[vec![65; 32_764]]).unwrap().len(), 32_767);
    }
}
