//! EXF-COL-004 : une valeur d'énumération inconnue est affichée brute.

use collabview_core::colab::{Shape, SubscriptionTier, Variant};

#[test]
fn partial_col_004_unknown_enum_values_display_their_raw_api_value() {
    assert_eq!(
        Variant::Unknown("VARIANT_QPU".to_owned()).api_value(),
        "VARIANT_QPU"
    );
    assert_eq!(Variant::Gpu.api_value(), "VARIANT_GPU");
    assert_eq!(
        Shape::Unknown("SHAPE_HUGE".to_owned()).api_value(),
        "SHAPE_HUGE"
    );
    assert_eq!(Shape::Highmem.api_value(), "SHAPE_HIGHMEM");
    assert_eq!(
        SubscriptionTier::Unknown("SUBSCRIPTION_TIER_ULTRA".to_owned()).api_value(),
        "SUBSCRIPTION_TIER_ULTRA"
    );
    assert_eq!(
        SubscriptionTier::ProPlus.api_value(),
        "SUBSCRIPTION_TIER_PRO_PLUS"
    );
}
