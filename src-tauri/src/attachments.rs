pub const MAX_ATTACHMENT_COUNT: usize = 10;
pub const MAX_ATTACHMENT_BYTES: u64 = 10 * 1024 * 1024;
pub const MAX_TOTAL_ATTACHMENT_BYTES: u64 = 25 * 1024 * 1024;
pub const MAX_ATTACHMENT_ID_LENGTH: usize = 64;
pub const MAX_ATTACHMENT_NAME_LENGTH: usize = 255;
pub const MAX_ATTACHMENT_MIME_LENGTH: usize = 255;

pub fn is_valid_attachment_count(count: usize) -> bool {
    count <= MAX_ATTACHMENT_COUNT
}

pub fn is_valid_attachment_size(size: u64) -> bool {
    size > 0 && size <= MAX_ATTACHMENT_BYTES
}

pub fn is_valid_total_attachment_size(total: u64) -> bool {
    total <= MAX_TOTAL_ATTACHMENT_BYTES
}

pub fn is_valid_attachment_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_ATTACHMENT_ID_LENGTH
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
}

pub fn is_safe_attachment_name(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && name.chars().count() <= MAX_ATTACHMENT_NAME_LENGTH
        && name
            .chars()
            .all(|character| !character.is_control() && character != '/' && character != '\\')
}

pub fn is_valid_attachment_mime(mime: &str) -> bool {
    !mime.is_empty() && mime.chars().count() <= MAX_ATTACHMENT_MIME_LENGTH
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIB: u64 = 1024 * 1024;

    #[test]
    fn defines_the_shared_count_and_byte_boundaries() {
        assert_eq!(MAX_ATTACHMENT_COUNT, 10);
        assert_eq!(MAX_ATTACHMENT_BYTES, 10 * MIB);
        assert_eq!(MAX_TOTAL_ATTACHMENT_BYTES, 25 * MIB);
        assert!(is_valid_attachment_count(10));
        assert!(!is_valid_attachment_count(11));
        assert!(is_valid_attachment_size(10 * MIB));
        assert!(!is_valid_attachment_size(10 * MIB + 1));
        assert!(!is_valid_attachment_size(0));
        assert!(is_valid_total_attachment_size(25 * MIB));
        assert!(!is_valid_total_attachment_size(25 * MIB + 1));
    }

    #[test]
    fn accepts_only_bounded_ascii_attachment_ids() {
        assert_eq!(MAX_ATTACHMENT_ID_LENGTH, 64);
        assert!(is_valid_attachment_id(&"a".repeat(64)));
        assert!(!is_valid_attachment_id(&"a".repeat(65)));
        assert!(is_valid_attachment_id("A0_-"));
        assert!(!is_valid_attachment_id(""));
        assert!(!is_valid_attachment_id("../escape"));
    }

    #[test]
    fn accepts_display_only_basenames_at_the_character_boundary() {
        assert_eq!(MAX_ATTACHMENT_NAME_LENGTH, 255);
        assert!(is_safe_attachment_name(&"a".repeat(255)));
        assert!(!is_safe_attachment_name(&"a".repeat(256)));
        assert!(is_safe_attachment_name("photo.png"));
        assert!(!is_safe_attachment_name(""));
        assert!(!is_safe_attachment_name("."));
        assert!(!is_safe_attachment_name(".."));
        assert!(!is_safe_attachment_name("folder/photo.png"));
        assert!(!is_safe_attachment_name("folder\\photo.png"));
        assert!(!is_safe_attachment_name("photo\0.png"));
    }

    #[test]
    fn accepts_nonempty_mime_types_at_the_character_boundary() {
        assert_eq!(MAX_ATTACHMENT_MIME_LENGTH, 255);
        assert!(is_valid_attachment_mime(&"a".repeat(255)));
        assert!(!is_valid_attachment_mime(&"a".repeat(256)));
        assert!(!is_valid_attachment_mime(""));
        assert!(is_valid_attachment_mime("image/png"));
    }
}
