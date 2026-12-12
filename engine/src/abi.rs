//! Conservative javac view of a class file (JVMS 4). Keep every declaration,
//! including package-private and synthetic members. Resolve constant pool
//! references by value so a new literal in a method cannot renumber the ABI.

type Bytes<'a> = &'a [u8];

fn take<'a>(input: &mut Bytes<'a>, n: usize) -> Option<Bytes<'a>> {
    let (head, tail) = input.split_at_checked(n)?;
    *input = tail;
    Some(head)
}

fn u2(input: &mut Bytes<'_>) -> Option<usize> {
    Some(u16::from_be_bytes(take(input, 2)?.try_into().ok()?) as usize)
}

struct Abi<'a> {
    pool: Vec<(u8, Bytes<'a>)>,
    hash: blake3::Hasher,
}

impl Abi<'_> {
    fn number(&mut self, input: &mut Bytes<'_>) -> Option<usize> {
        let value = u2(input)?;
        self.hash.update(&(value as u16).to_be_bytes());
        Some(value)
    }

    fn reference(&mut self, input: &mut Bytes<'_>) -> Option<()> {
        let (tag, mut value) = *self.pool.get(u2(input)?)?;
        self.hash.update(&[tag]);
        if matches!(tag, 7 | 8) {
            let (1, utf) = *self.pool.get(u2(&mut value)?)? else {
                return None;
            };
            value = utf;
        } else if !matches!(tag, 0 | 1 | 3..=6) {
            return None;
        }
        self.hash.update(&(value.len() as u32).to_be_bytes());
        self.hash.update(value);
        Some(())
    }

    fn references(&mut self, input: &mut Bytes<'_>) -> Option<()> {
        for _ in 0..self.number(input)? {
            self.reference(input)?;
        }
        Some(())
    }

    fn attributes(&mut self, input: &mut Bytes<'_>, method: bool) -> Option<()> {
        for _ in 0..self.number(input)? {
            let (1, name) = *self.pool.get(u2(input)?)? else {
                return None;
            };
            let len = u32::from_be_bytes(take(input, 4)?.try_into().ok()?);
            let mut data = take(input, len as usize)?;
            self.hash.update(&(name.len() as u16).to_be_bytes());
            self.hash.update(name);
            match name {
                b"Code" if method => continue,
                b"SourceFile" | b"Signature" | b"ConstantValue" | b"NestHost" => {
                    self.reference(&mut data)?;
                }
                b"Exceptions" | b"NestMembers" | b"PermittedSubclasses" => {
                    self.references(&mut data)?;
                }
                b"InnerClasses" => {
                    for _ in 0..self.number(&mut data)? {
                        for _ in 0..3 {
                            self.reference(&mut data)?;
                        }
                        self.number(&mut data)?;
                    }
                }
                b"MethodParameters" => {
                    let count = take(&mut data, 1)?[0];
                    self.hash.update(&[count]);
                    for _ in 0..count {
                        self.reference(&mut data)?;
                        self.number(&mut data)?;
                    }
                }
                b"Deprecated" | b"Synthetic" => {}
                // Annotations, records, modules and unfamiliar attributes can
                // carry arbitrary pool references. Use the original class.
                _ => return None,
            }
            if !data.is_empty() {
                return None;
            }
        }
        Some(())
    }
}

pub(crate) fn digest(mut input: Bytes<'_>) -> Option<blake3::Hash> {
    if take(&mut input, 4)? != b"\xca\xfe\xba\xbe" {
        return None;
    }
    let mut hash = blake3::Hasher::new();
    hash.update(b"javac-abi-v1\0");
    hash.update(take(&mut input, 4)?);
    let count = u2(&mut input)?;
    let mut pool: Vec<(u8, Bytes<'_>)> = vec![(0, &[])];
    while pool.len() < count {
        let tag = take(&mut input, 1)?[0];
        let n = match tag {
            1 => u2(&mut input)?,
            3 | 4 | 9..=12 | 17 | 18 => 4,
            5 | 6 => 8,
            7 | 8 | 16 | 19 | 20 => 2,
            15 => 3,
            _ => return None,
        };
        pool.push((tag, take(&mut input, n)?));
        if matches!(tag, 5 | 6) {
            pool.push((255, &[]));
        }
    }
    if pool.len() != count {
        return None;
    }
    let mut abi = Abi { pool, hash };
    abi.number(&mut input)?;
    abi.reference(&mut input)?;
    abi.reference(&mut input)?;
    abi.references(&mut input)?;
    for method in [false, true] {
        for _ in 0..abi.number(&mut input)? {
            abi.number(&mut input)?;
            abi.reference(&mut input)?;
            abi.reference(&mut input)?;
            abi.attributes(&mut input, method)?;
        }
    }
    abi.attributes(&mut input, false)?;
    input.is_empty().then(|| abi.hash.finalize())
}
