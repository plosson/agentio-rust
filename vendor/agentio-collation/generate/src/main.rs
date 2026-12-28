use icu_collator::provider::*;
use icu_normalizer::provider::{NormalizerNfdDataV1, NormalizerNfdTablesV1};
use icu_provider::{
    export::{DataExporter, ExportMarker},
    prelude::*,
};
use icu_provider_blob::export::BlobExporter;
use icu_provider_source::{CollationRootHan, SourceDataProvider};
fn main() {
    let provider = SourceDataProvider::new_custom()
        .with_icuexport_for_tag("release-79.1")
        .with_collation_root_han(CollationRootHan::Unihan);
    let mut bytes = Vec::new();
    {
        let mut exporter = BlobExporter::new_with_sink(Box::new(&mut bytes));
        for marker in [
            CollationRootV1::INFO,
            CollationSpecialPrimariesV1::INFO,
            CollationDiacriticsV1::INFO,
            CollationJamoV1::INFO,
            CollationMetadataV1::INFO,
            NormalizerNfdDataV1::INFO,
            NormalizerNfdTablesV1::INFO,
        ] {
            let payload = DynamicDataProvider::<ExportMarker>::load_data(
                &provider,
                marker,
                Default::default(),
            )
            .unwrap()
            .payload;
            exporter
                .put_payload(marker, Default::default(), &payload)
                .unwrap();
            exporter.flush(marker, Default::default()).unwrap();
        }
        exporter.close().unwrap();
    }
    std::fs::write("unihan.postcard", bytes).unwrap();
}
