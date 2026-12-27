use super::super::{
    Aabb, BlasGeometry, Geometries, GeometryShape, check_geometries, shape_difference,
};
use super::{
    LinearSweptSpheres, LinearSweptSpheresEndCaps, LinearSweptSpheresIndexing, SegmentData,
    SphereData, Spheres,
};
use crate::error::ErrorKind;

const CENTRES: [[f32; 3]; 3] = [[0.0, 0.0, 3.0], [4.0, 0.0, 5.0], [8.0, 1.0, 5.0]];
const RADII: [f32; 3] = [1.0, 0.0, 2.0];

/// Returns the message of the refusal of a build of `geometry`, without its
/// start.
fn rejected(geometry: BlasGeometry<'_>) -> String {
    let error = check_geometries(&[geometry], None).expect_err("the geometry is refused");
    assert_eq!(error.kind(), ErrorKind::InvalidArgument);
    error
        .to_string()
        .strip_prefix("cannot build a bottom-level acceleration structure: ")
        .expect("the message names the operation")
        .to_owned()
}

fn segments(indices: &[u32], indexing: LinearSweptSpheresIndexing) -> BlasGeometry<'_> {
    BlasGeometry::linear_swept_spheres(&CENTRES, &RADII, indices, indexing)
}

#[test]
fn spheres_and_segments_pass_with_their_data_and_the_default_end_caps() {
    let spheres = [BlasGeometry::spheres(&CENTRES, &RADII).with_opaque(false)];
    let data = SphereData {
        centres: &CENTRES,
        radii: &RADII,
    };
    assert_eq!(
        check_geometries(&spheres, None).expect("the spheres pass"),
        Geometries::Spheres(vec![Spheres {
            data,
            opaque: false,
        }])
    );
    let swept = [
        segments(&[0, 1], LinearSweptSpheresIndexing::Successive),
        segments(&[2, 0, 1, 1], LinearSweptSpheresIndexing::List)
            .with_end_caps(LinearSweptSpheresEndCaps::None),
    ];
    assert_eq!(
        check_geometries(&swept, None).expect("the segments pass"),
        Geometries::LinearSweptSpheres(vec![
            LinearSweptSpheres {
                data: SegmentData {
                    vertices: data,
                    indices: &[0, 1],
                    indexing: LinearSweptSpheresIndexing::Successive,
                },
                end_caps: LinearSweptSpheresEndCaps::Chained,
                opaque: true,
            },
            LinearSweptSpheres {
                data: SegmentData {
                    vertices: data,
                    indices: &[2, 0, 1, 1],
                    indexing: LinearSweptSpheresIndexing::List,
                },
                end_caps: LinearSweptSpheresEndCaps::None,
                opaque: true,
            },
        ])
    );
}

#[test]
fn a_setting_of_another_kind_of_geometry_is_refused() {
    let of = "the geometry 0 of the bottom-level acceleration structure";
    let boxes = [Aabb::new([0.0; 3], [1.0; 3])];
    let caps = LinearSweptSpheresEndCaps::Chained;
    let cases = [
        (
            BlasGeometry::spheres(&CENTRES, &RADII).with_indices(&[0]),
            "holds spheres and has indices, which only triangles take",
        ),
        (
            segments(&[0], LinearSweptSpheresIndexing::Successive).with_indices(&[0]),
            "holds linear swept spheres and has indices of `with_indices`, which only triangles take",
        ),
        (
            BlasGeometry::spheres(&CENTRES, &RADII).with_end_caps(caps),
            "holds spheres and has end caps, which only linear swept spheres take",
        ),
        (
            BlasGeometry::triangles(&CENTRES).with_end_caps(caps),
            "holds triangles and has end caps, which only linear swept spheres take",
        ),
        (
            BlasGeometry::aabbs(&boxes).with_end_caps(caps),
            "holds boxes and has end caps, which only linear swept spheres take",
        ),
        (
            BlasGeometry::spheres(&CENTRES, &RADII).with_opacity_micromap(&[], &[]),
            "holds spheres and has an opacity micromap, which only triangles take",
        ),
    ];
    for (geometry, problem) in cases {
        assert_eq!(rejected(geometry), format!("{of} {problem}"));
    }
}

#[test]
fn spheres_and_segments_do_not_share_a_structure() {
    let error = check_geometries(
        &[
            BlasGeometry::spheres(&CENTRES, &RADII),
            segments(&[0], LinearSweptSpheresIndexing::Successive),
        ],
        None,
    )
    .expect_err("the kinds differ");
    assert_eq!(
        error.to_string(),
        "cannot build a bottom-level acceleration structure: the geometry 1 of the bottom-level acceleration structure holds linear swept spheres, and the geometry 0 holds spheres, and the geometries of one structure hold one kind"
    );
}

#[test]
fn an_update_with_another_number_of_geometries_differs() {
    let geometry = BlasGeometry::spheres(&CENTRES, &RADII);
    let shape = check_geometries(&[geometry; 2], None)
        .expect("the build passes")
        .shape();
    let update = check_geometries(&[geometry], Some(&shape)).expect("the update passes");
    assert_eq!(
        shape_difference(&shape, &update).as_deref(),
        Some(
            "the update has 1 geometries, and the build of the bottom-level acceleration structure had 2"
        )
    );
}

/// Returns what of `update` differs from the build of `build`, or `None` when
/// an update takes it.
fn difference(build: BlasGeometry<'_>, update: BlasGeometry<'_>) -> Option<String> {
    let shape: Vec<GeometryShape> = check_geometries(&[build], None)
        .expect("the build passes")
        .shape();
    let checked = check_geometries(&[update], Some(&shape)).expect("the update passes");
    let text = shape_difference(&shape, &checked)?;
    let (_, rest) = text
        .split_once("the geometry 0 of the update differs in ")
        .expect("the message names the geometry");
    let (what, _) = rest
        .split_once(" from that of the build")
        .expect("the message names the difference");
    Some(what.to_owned())
}

#[test]
fn an_update_moves_and_resizes_spheres_and_keeps_the_rest_of_the_build() {
    let moved = CENTRES.map(|[x, y, z]| [x + 1.0, y, z]);
    let build = BlasGeometry::spheres(&CENTRES, &RADII);
    assert_eq!(
        difference(build, BlasGeometry::spheres(&moved, &[3.0; 3])),
        None
    );
    for (update, what) in [
        (
            BlasGeometry::spheres(&CENTRES[..2], &RADII[..2]),
            "its count of spheres",
        ),
        (build.with_opaque(false), "its opacity"),
        (BlasGeometry::triangles(&CENTRES), "its kind"),
    ] {
        assert_eq!(difference(build, update).as_deref(), Some(what));
    }

    let successive = LinearSweptSpheresIndexing::Successive;
    let swept =
        |centres, indexing| BlasGeometry::linear_swept_spheres(centres, &RADII, &[0, 1], indexing);
    let build = swept(&CENTRES, successive);
    assert_eq!(difference(build, swept(&moved, successive)), None);
    for (update, what) in [
        (
            BlasGeometry::linear_swept_spheres(&moved, &RADII, &[1, 0], successive),
            "its indices",
        ),
        (
            BlasGeometry::linear_swept_spheres(&moved, &RADII, &[0], successive),
            "its indices",
        ),
        (
            BlasGeometry::linear_swept_spheres(&[[0.0; 3]; 4], &[1.0; 4], &[0, 1], successive),
            "its vertex count",
        ),
        (
            swept(&moved, LinearSweptSpheresIndexing::List),
            "its indexing mode",
        ),
        (
            build.with_end_caps(LinearSweptSpheresEndCaps::None),
            "its end caps",
        ),
        (build.with_opaque(false), "its opacity"),
        (BlasGeometry::spheres(&CENTRES, &RADII), "its kind"),
    ] {
        assert_eq!(difference(build, update).as_deref(), Some(what));
    }
}
