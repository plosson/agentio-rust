// Bun's localeCompare uses ICU's root Unihan ordering. The smaller default
// ICU4X data sorts Han characters by code point instead of radical and stroke.
use icu_collator::Collator;
use icu_provider_blob::BlobDataProvider;
use std::{cmp::Ordering, sync::LazyLock};

pub fn compare(left: &str, right: &str) -> Ordering {
    static COLLATOR: LazyLock<Collator> = LazyLock::new(|| {
        let provider =
            BlobDataProvider::try_new_from_static_blob(include_bytes!("../unihan.postcard"))
                .expect("embedded ICU data");
        Collator::try_new_with_buffer_provider(&provider, Default::default(), Default::default())
            .expect("root Unihan collator")
    });
    COLLATOR.as_borrowed().compare(left, right)
}
