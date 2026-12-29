//! Count ASCII prefix matches with a buffer borrowed from the caller

use bloodlust::contract;

/// Which part of the workspace was too small
#[derive(Debug, PartialEq, Eq)]
pub enum Short {
    /// The whole buffer could not hold the prefix
    Prefix,
    /// The space after the prefix could not hold a word
    Word,
}

/// Copies a word in ASCII lowercase and returns it with the unused space, or `None` if too long
pub fn lowercase<'a>(space: &'a mut [u8], input: &[u8]) -> Option<(&'a [u8], &'a mut [u8])> {
    let (word, rest) = space.split_at_mut_checked(input.len())?;
    word.copy_from_slice(input);
    word.make_ascii_lowercase();
    Some((word, rest))
}

/// Counts words that start with the prefix, ignoring ASCII case
///
/// # Errors
///
/// Returns [`Short`] if the prefix or a word does not fit. Earlier writes remain in the buffer
#[contract(effects(), no_alloc(runtime))]
pub fn count_matches(space: &mut [u8], prefix: &[u8], words: &[&[u8]]) -> Result<usize, Short> {
    let (prefix, rest) = lowercase(space, prefix).ok_or(Short::Prefix)?;
    let mut matches = 0;
    for input in words {
        // each word borrows the same tail while the prefix stays live
        let (word, _) = lowercase(rest, input).ok_or(Short::Word)?;
        if word.starts_with(prefix) {
            matches += 1;
        }
    }
    Ok(matches)
}
