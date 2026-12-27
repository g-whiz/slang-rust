use super::super::{BlasGeometry, Geometries, GeometryShape, check_geometries, shape_difference};
use super::{MicromapData, OpacityMicromapEntry, OpacityMicromapIndex};
use crate::error::{ErrorKind, Result};

const OF: &str = "the geometry 0 of the bottom-level acceleration structure";

/// The vertices of four triangles.
const VERTICES: [[f32; 3]; 12] = [[0.0; 3]; 12];

fn check(geometry: BlasGeometry<'_>) -> Result<MicromapData<'_>> {
    match check_geometries(&[geometry], None)? {
        Geometries::Triangles(mut list) => Ok(list
            .pop()
            .and_then(|geometry| geometry.micromap)
            .expect("the geometry has a micromap")),
        other => panic!("the geometry holds no triangles: {other:?}"),
    }
}

fn rejected(geometry: BlasGeometry<'_>) -> String {
    let error = check(geometry).expect_err("the geometry is refused");
    assert_eq!(error.kind(), ErrorKind::InvalidArgument);
    error
        .to_string()
        .strip_prefix("cannot build a bottom-level acceleration structure: ")
        .expect("the message names the operation")
        .to_owned()
}

#[test]
fn the_triangles_of_a_geometry_with_indices_are_those_of_its_indices() {
    let entries = [OpacityMicromapEntry::two_state(0, &[1])];
    let geometry = BlasGeometry::triangles(&VERTICES).with_indices(&[0, 1, 2]);
    let one = [OpacityMicromapIndex::Entry(0)];
    assert_eq!(
        check(geometry.with_opacity_micromap(&entries, &one)).expect("one triangle has one index"),
        MicromapData {
            entries: &entries,
            indices: &one,
        }
    );
    let four = [OpacityMicromapIndex::Entry(0); 4];
    assert_eq!(
        rejected(geometry.with_opacity_micromap(&entries, &four)),
        format!("{OF} has 1 triangles and 4 opacity micromap indices, and each triangle takes one")
    );
}

#[test]
fn a_micromap_without_a_used_entry_is_refused() {
    let entries = [OpacityMicromapEntry::two_state(0, &[1])];
    let special = [
        OpacityMicromapIndex::Transparent,
        OpacityMicromapIndex::Opaque,
        OpacityMicromapIndex::UnknownTransparent,
        OpacityMicromapIndex::UnknownOpaque,
    ];
    assert_eq!(
        rejected(BlasGeometry::triangles(&VERTICES).with_opacity_micromap(&entries, &special)),
        format!(
            "no triangle of {OF} names an entry of its opacity micromap, so use an opaque geometry without a micromap, or leave the geometry out"
        )
    );
}

#[test]
fn a_micromap_turns_the_opacity_off_and_an_opaque_geometry_with_one_is_refused() {
    let entries = [OpacityMicromapEntry::two_state(0, &[1])];
    let indices = [OpacityMicromapIndex::Entry(0); 4];
    let geometry = BlasGeometry::triangles(&VERTICES)
        .with_opaque(true)
        .with_opacity_micromap(&entries, &indices);
    check(geometry).expect("the micromap turns the opacity off");
    assert_eq!(
        rejected(geometry.with_opaque(true)),
        format!(
            "{OF} has an opacity micromap and is opaque, which exclude each other, so leave out `with_opaque(true)`"
        )
    );
}

#[test]
fn an_update_names_no_micromap_and_is_not_opaque() {
    let entries = [OpacityMicromapEntry::two_state(0, &[1])];
    let indices = [OpacityMicromapIndex::Entry(0); 4];
    let plain = BlasGeometry::triangles(&VERTICES);
    let built = plain.with_opacity_micromap(&entries, &indices);
    let shape: Vec<GeometryShape> = check_geometries(&[built], None)
        .expect("the build passes")
        .shape();
    let error = check_geometries(&[built], Some(&shape)).expect_err("the update names a micromap");
    assert_eq!(error.kind(), ErrorKind::InvalidArgument);
    assert_eq!(
        error.to_string(),
        format!(
            "cannot update an acceleration structure: {OF} names an opacity micromap, and an update keeps the micromap of the build, so leave it out and give the geometry the opacity of the build, which is `with_opaque(false)` for one built with a micromap"
        )
    );
    let difference = |geometry| {
        let checked = check_geometries(&[geometry], Some(&shape)).expect("the geometry passes");
        shape_difference(&shape, &checked)
    };
    assert_eq!(difference(plain.with_opaque(false)), None);
    let opaque = difference(plain).expect("an opaque geometry differs");
    assert!(opaque.contains("differs in its opacity"), "{opaque}");
}
