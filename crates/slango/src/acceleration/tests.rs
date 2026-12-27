use super::{
    Aabb, Aabbs, BUILD_BLAS, BlasGeometry, Geometries, GeometryShape, IDENTITY, InstanceFlags,
    RayTracingSupport, ReadUpdates, Triangles, Updates, check_geometries, check_instance, count,
    shape_difference,
};
use crate::error::ErrorKind;
use crate::ray_tracing::RayTracingPipelineFlags;

const TRIANGLE: [[f32; 3]; 3] = [[0.0, 0.0, 1.0], [1.0, 0.0, 1.0], [0.0, 1.0, 1.0]];

fn rejected(geometries: &[BlasGeometry<'_>]) -> String {
    let error = check_geometries(geometries, None).expect_err("the geometries are refused");
    assert_eq!(error.kind(), ErrorKind::InvalidArgument);
    error.to_string()
}

fn message(detail: &str) -> String {
    format!("cannot build a bottom-level acceleration structure: {detail}")
}

#[test]
fn triangles_with_and_without_indices_pass_with_their_counts() {
    let quad = [
        [0.0, 0.0, 0.0],
        [1.0, 0.0, 0.0],
        [1.0, 1.0, 0.0],
        [0.0, 1.0, 0.0],
    ];
    let indices = [0, 1, 2, 0, 2, 3];
    let geometries = [
        BlasGeometry::triangles(&TRIANGLE),
        BlasGeometry::triangles(&quad)
            .with_indices(&indices)
            .with_opaque(false),
    ];
    assert_eq!(
        check_geometries(&geometries, None).expect("the geometries pass"),
        Geometries::Triangles(vec![
            Triangles {
                vertices: &TRIANGLE,
                vertex_count: 3,
                indices: None,
                micromap: None,
                opaque: true,
            },
            Triangles {
                vertices: &quad,
                vertex_count: 4,
                indices: Some((&indices, 6)),
                micromap: None,
                opaque: false,
            },
        ])
    );
}

#[test]
fn boxes_pass_with_their_counts_and_a_box_with_a_value_that_is_not_a_number_is_kept() {
    let boxes = [
        Aabb::new([0.0, 0.0, 0.0], [1.0, 1.0, 1.0]),
        Aabb::new([2.0, 2.0, 2.0], [2.0, 2.0, 2.0]),
        Aabb::new([f32::NAN, 0.0, 0.0], [1.0, 1.0, 1.0]),
    ];
    let geometries = [BlasGeometry::aabbs(&boxes).with_opaque(false)];
    let checked = check_geometries(&geometries, None).expect("the boxes pass");
    let Geometries::Aabbs(list) = checked else {
        panic!("the geometries are triangles: {checked:?}");
    };
    let [
        Aabbs {
            boxes: kept,
            count,
            opaque,
        },
    ] = list.as_slice()
    else {
        panic!("not one geometry: {list:?}");
    };
    assert!(std::ptr::eq(*kept, boxes.as_slice()));
    assert_eq!((*count, *opaque), (3, false));
}

#[test]
fn an_empty_list_of_geometries_is_refused() {
    assert_eq!(
        rejected(&[]),
        message("the bottom-level acceleration structure has no geometry")
    );
}

#[test]
fn geometries_of_two_kinds_are_refused_in_either_order() {
    let boxes = [Aabb::new([0.0; 3], [1.0; 3])];
    assert_eq!(
        rejected(&[
            BlasGeometry::triangles(&TRIANGLE),
            BlasGeometry::aabbs(&boxes)
        ]),
        message(
            "the geometry 1 of the bottom-level acceleration structure holds boxes, and the geometry 0 holds triangles, and the geometries of one structure hold one kind"
        )
    );
    assert_eq!(
        rejected(&[
            BlasGeometry::aabbs(&boxes),
            BlasGeometry::triangles(&TRIANGLE)
        ]),
        message(
            "the geometry 1 of the bottom-level acceleration structure holds triangles, and the geometry 0 holds boxes, and the geometries of one structure hold one kind"
        )
    );
}

#[test]
fn triangles_without_vertices_are_refused() {
    assert_eq!(
        rejected(&[BlasGeometry::triangles(&[])]),
        message("the geometry 0 of the bottom-level acceleration structure has no vertex")
    );
}

#[test]
fn an_index_count_that_is_not_a_multiple_of_three_above_zero_is_refused() {
    for indices in [&[][..], &[0, 1][..], &[0, 1, 2, 0][..]] {
        assert_eq!(
            rejected(&[BlasGeometry::triangles(&TRIANGLE).with_indices(indices)]),
            message(&format!(
                "the geometry 0 of the bottom-level acceleration structure has {} indices, and an index count is a multiple of 3 above 0",
                indices.len()
            ))
        );
    }
}

#[test]
fn an_index_past_the_vertex_count_is_refused_and_the_last_vertex_is_not() {
    assert_eq!(
        rejected(&[BlasGeometry::triangles(&TRIANGLE).with_indices(&[0, 2, 3])]),
        message(
            "the geometry 0 of the bottom-level acceleration structure has the index 3 at the position 2, past its 3 vertices"
        )
    );
    check_geometries(
        &[BlasGeometry::triangles(&TRIANGLE).with_indices(&[2, 1, 0])],
        None,
    )
    .expect("every index names a vertex");
}

#[test]
fn a_vertex_count_without_indices_that_is_not_a_multiple_of_three_is_refused() {
    let vertices = [[0.0; 3]; 4];
    assert_eq!(
        rejected(&[BlasGeometry::triangles(&vertices)]),
        message(
            "the geometry 0 of the bottom-level acceleration structure has 4 vertices and no indices, and without indices a vertex count is a multiple of 3"
        )
    );
}

#[test]
fn boxes_with_indices_are_refused() {
    let boxes = [Aabb::new([0.0; 3], [1.0; 3])];
    assert_eq!(
        rejected(&[BlasGeometry::aabbs(&boxes).with_indices(&[0, 1, 2])]),
        message(
            "the geometry 0 of the bottom-level acceleration structure holds boxes and has indices, which only triangles take"
        )
    );
}

#[test]
fn a_geometry_without_boxes_is_refused() {
    assert_eq!(
        rejected(&[BlasGeometry::aabbs(&[])]),
        message("the geometry 0 of the bottom-level acceleration structure has no box")
    );
}

#[test]
fn a_box_with_its_minimum_above_its_maximum_is_refused_on_each_axis() {
    for (axis, name) in ["x", "y", "z"].into_iter().enumerate() {
        let mut min = [0.0; 3];
        min[axis] = 2.0;
        let boxes = [Aabb::new([0.0; 3], [1.0; 3]), Aabb::new(min, [1.0; 3])];
        assert_eq!(
            rejected(&[BlasGeometry::aabbs(&boxes)]),
            message(&format!(
                "the box 1 of the geometry 0 of the bottom-level acceleration structure has the minimum 2 above the maximum 1 on the {name} axis"
            ))
        );
    }
}

#[test]
fn a_count_fits_a_u32_up_to_its_largest_value() {
    let largest = usize::try_from(u32::MAX).expect("a u32 fits a usize");
    assert_eq!(
        count(largest, "vertices", "the geometry 0", BUILD_BLAS).expect("the count fits"),
        u32::MAX
    );
    let error = count(largest + 1, "vertices", "the geometry 0", BUILD_BLAS)
        .expect_err("the count does not fit");
    assert_eq!(error.kind(), ErrorKind::InvalidArgument);
    assert_eq!(
        error.to_string(),
        message(&format!(
            "the geometry 0 has {} vertices, more than the {} that a count of a build holds",
            largest + 1,
            u32::MAX
        ))
    );
}

fn triangles(vertex_count: u32, indices: Option<&[u32]>, opaque: bool) -> GeometryShape {
    GeometryShape::Triangles {
        vertex_count,
        indices: indices.map(Into::into),
        opaque,
    }
}

fn boxes(count: u32, opaque: bool) -> GeometryShape {
    GeometryShape::Aabbs { count, opaque }
}

#[test]
fn the_shape_of_checked_geometries_holds_their_counts_indices_and_opacity() {
    let indices = [0, 1, 2];
    let geometries = [
        BlasGeometry::triangles(&TRIANGLE),
        BlasGeometry::triangles(&TRIANGLE)
            .with_indices(&indices)
            .with_opaque(false),
    ];
    assert_eq!(
        check_geometries(&geometries, None)
            .expect("the geometries pass")
            .shape(),
        [
            triangles(3, None, true),
            triangles(3, Some(&indices), false)
        ]
    );
    let aabbs = [Aabb::new([0.0; 3], [1.0; 3])];
    assert_eq!(
        check_geometries(&[BlasGeometry::aabbs(&aabbs)], None)
            .expect("the boxes pass")
            .shape(),
        [boxes(1, true)]
    );
}

const SQUARE: [[f32; 3]; 4] = [
    [0.0, 0.0, 1.0],
    [1.0, 0.0, 1.0],
    [1.0, 1.0, 1.0],
    [0.0, 1.0, 1.0],
];

fn differs(what: &str) -> String {
    format!(
        "the geometry 0 of the update differs in {what} from that of the build of the bottom-level acceleration structure, and an update keeps the shape of the build"
    )
}

/// Checks `update` as an update of a build of the shape `build`, and returns
/// the message of its refusal, or `None` when it has the shape of the build.
fn update_refusal(build: &[GeometryShape], update: &[BlasGeometry<'_>]) -> Option<String> {
    match check_geometries(update, Some(build)) {
        Err(error) => {
            assert_eq!(error.kind(), ErrorKind::InvalidArgument);
            Some(error.to_string())
        }
        Ok(checked) => shape_difference(build, &checked)
            .map(|difference| format!("cannot update an acceleration structure: {difference}")),
    }
}

#[test]
fn an_update_of_the_shape_of_the_build_has_no_difference() {
    let build = [
        triangles(4, Some(&[0, 1, 2, 0, 2, 3]), true),
        triangles(3, None, false),
    ];
    let update = [
        BlasGeometry::triangles(&SQUARE).with_indices(&[0, 1, 2, 0, 2, 3]),
        BlasGeometry::triangles(&TRIANGLE).with_opaque(false),
    ];
    assert_eq!(update_refusal(&build, &update), None);
}

#[test]
fn each_difference_of_the_shape_of_an_update_is_named() {
    let build = [triangles(4, Some(&[0, 1, 2]), true)];
    let boxes_of_update = [Aabb::new([0.0; 3], [1.0; 3])];
    let cases = [
        (BlasGeometry::aabbs(&boxes_of_update), "its kind"),
        (
            BlasGeometry::triangles(&TRIANGLE).with_indices(&[0, 1, 2]),
            "its vertex count",
        ),
        (
            BlasGeometry::triangles(&SQUARE).with_indices(&[2, 1, 0]),
            "its indices",
        ),
        (
            BlasGeometry::triangles(&SQUARE).with_indices(&[0, 1, 2, 0, 2, 3]),
            "its indices",
        ),
        (BlasGeometry::triangles(&SQUARE[..3]), "its vertex count"),
        (
            BlasGeometry::triangles(&SQUARE)
                .with_indices(&[0, 1, 2])
                .with_opaque(false),
            "its opacity",
        ),
    ];
    for (update, what) in cases {
        assert_eq!(
            update_refusal(&build, &[update]),
            Some(format!(
                "cannot update an acceleration structure: {}",
                differs(what)
            ))
        );
    }
    let build = [triangles(3, None, true)];
    assert_eq!(
        update_refusal(
            &build,
            &[BlasGeometry::triangles(&TRIANGLE).with_indices(&[0, 1, 2])]
        ),
        Some(format!(
            "cannot update an acceleration structure: {}",
            differs("its indices")
        ))
    );
    let build = [boxes(2, true)];
    let two = [Aabb::new([0.0; 3], [1.0; 3]); 2];
    let three = [Aabb::new([0.0; 3], [1.0; 3]); 3];
    for (update, what) in [
        (BlasGeometry::aabbs(&three), "its count of boxes"),
        (BlasGeometry::aabbs(&two).with_opaque(false), "its opacity"),
        (BlasGeometry::triangles(&TRIANGLE), "its kind"),
    ] {
        assert_eq!(
            update_refusal(&build, &[update]),
            Some(format!(
                "cannot update an acceleration structure: {}",
                differs(what)
            ))
        );
    }
    assert_eq!(
        update_refusal(
            &build,
            &[BlasGeometry::aabbs(&two), BlasGeometry::aabbs(&two)]
        ),
        Some(
            "cannot update an acceleration structure: the update has 2 geometries, and the build of the bottom-level acceleration structure had 1"
                .to_owned()
        )
    );
}

#[test]
fn an_update_reports_an_index_past_the_vertex_count_before_other_indices() {
    let build = [triangles(4, Some(&[0, 1, 2]), true)];
    assert_eq!(
        update_refusal(
            &build,
            &[BlasGeometry::triangles(&SQUARE).with_indices(&[1, 2, 4])]
        ),
        Some(
            "cannot update an acceleration structure: the geometry 0 of the bottom-level acceleration structure has the index 4 at the position 2, past its 4 vertices"
                .to_owned()
        )
    );
}

#[test]
fn an_instance_takes_the_identifier_of_its_position_unless_it_has_its_own() {
    assert_eq!(
        check_instance(5, None, 0, &IDENTITY, InstanceFlags::empty()),
        Ok(5)
    );
    assert_eq!(
        check_instance(
            5,
            Some(9),
            0,
            &IDENTITY,
            InstanceFlags::all() - InstanceFlags::NO_OPAQUE
        ),
        Ok(9)
    );
}

#[test]
fn an_identifier_and_an_offset_of_a_hit_group_below_two_to_the_twenty_four_pass() {
    let largest = (1 << 24) - 1;
    assert_eq!(
        check_instance(0, Some(largest), largest, &IDENTITY, InstanceFlags::empty()),
        Ok(largest)
    );
}

#[test]
fn an_identifier_of_two_to_the_twenty_four_is_refused_whether_given_or_from_its_position() {
    assert_eq!(
        check_instance(0, Some(1 << 24), 0, &IDENTITY, InstanceFlags::empty()),
        Err(
            "has the identifier 16777216 that it was given, and an identifier is below 2^24"
                .to_owned()
        )
    );
    assert_eq!(
        check_instance(1 << 24, None, 0, &IDENTITY, InstanceFlags::empty()),
        Err(
            "has the identifier 16777216 of its position, and an identifier is below 2^24"
                .to_owned()
        )
    );
}

#[test]
fn an_offset_of_a_hit_group_of_two_to_the_twenty_four_is_refused() {
    assert_eq!(
        check_instance(0, None, 1 << 24, &IDENTITY, InstanceFlags::empty()),
        Err("has the offset 16777216 of its hit group, and an offset is below 2^24".to_owned())
    );
}

#[test]
fn a_transform_with_a_value_that_is_not_finite_is_refused() {
    for value in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        let mut transform = IDENTITY;
        transform[2][3] = value;
        assert_eq!(
            check_instance(0, None, 0, &transform, InstanceFlags::empty()),
            Err(format!(
                "has the value {value} in its transform, which is not finite"
            ))
        );
    }
}

#[test]
fn a_transform_without_an_inverse_is_refused_and_the_smallest_and_largest_scales_pass() {
    let mut flat = IDENTITY;
    flat[2][2] = 0.0;
    let dependent = [
        [1.0, 2.0, 3.0, 0.0],
        [2.0, 4.0, 6.0, 0.0],
        [0.0, 1.0, 5.0, 0.0],
    ];
    for transform in [flat, dependent] {
        assert_eq!(
            check_instance(0, None, 0, &transform, InstanceFlags::empty()),
            Err(
                "has a transform without an inverse, whose first three columns have the determinant 0"
                    .to_owned()
            )
        );
    }
    for scale in [f32::from_bits(1), f32::MAX, -1.0] {
        let scaled = IDENTITY.map(|row| row.map(|value| value * scale));
        assert_eq!(
            check_instance(0, None, 0, &scaled, InstanceFlags::empty()),
            Ok(0)
        );
    }
}

#[test]
fn the_flags_force_opaque_and_no_opaque_are_refused_together() {
    assert_eq!(
        check_instance(
            0,
            None,
            0,
            &IDENTITY,
            InstanceFlags::FORCE_OPAQUE | InstanceFlags::NO_OPAQUE
        ),
        Err(
            "has both of the flags FORCE_OPAQUE and NO_OPAQUE, which exclude each other".to_owned()
        )
    );
}

#[test]
fn flags_with_a_bit_that_no_instance_flag_defines_are_refused() {
    assert_eq!(
        check_instance(
            0,
            None,
            0,
            &IDENTITY,
            InstanceFlags::from_bits_retain(1 << 5)
        ),
        Err("has the flags 0x20, with a bit that no instance flag defines".to_owned())
    );
}

#[test]
fn the_support_reports_each_part_of_ray_tracing_apart() {
    let support = RayTracingSupport::new(true, false, true, RayTracingPipelineFlags::empty());
    assert_eq!(
        (
            support.acceleration_structures(),
            support.pipelines(),
            support.ray_queries()
        ),
        (true, false, true)
    );
    let geometries = |flags| {
        let support = RayTracingSupport::new(false, false, false, flags);
        (
            support.spheres(),
            support.linear_swept_spheres(),
            support.opacity_micromaps(),
        )
    };
    for (flags, offered) in [
        (RayTracingPipelineFlags::empty(), (false, false, false)),
        (RayTracingPipelineFlags::SPHERES, (true, false, false)),
        (
            RayTracingPipelineFlags::LINEAR_SWEPT_SPHERES,
            (false, true, false),
        ),
        (
            RayTracingPipelineFlags::OPACITY_MICROMAPS,
            (false, false, true),
        ),
    ] {
        assert_eq!(geometries(flags), offered, "{flags:?}");
    }
}

fn assert_send_sync<T: Send + Sync + 'static>() {}

#[test]
fn the_value_types_of_ray_tracing_are_send_and_sync() {
    assert_send_sync::<RayTracingSupport>();
    assert_send_sync::<Aabb>();
    assert_send_sync::<super::BlasOptions>();
    assert_send_sync::<super::TlasOptions>();
    assert_send_sync::<super::BuildPreference>();
    assert_send_sync::<InstanceFlags>();
    assert_send_sync::<BlasGeometry<'_>>();
    assert_send_sync::<super::OpacityMicromapEntry<'_>>();
    assert_send_sync::<super::OpacityMicromapIndex>();
    assert_send_sync::<super::LinearSweptSpheresIndexing>();
    assert_send_sync::<super::LinearSweptSpheresEndCaps>();
}

#[test]
fn a_structure_is_stale_after_an_update_of_any_blas_until_it_reads_them_again() {
    let (first, second) = (Updates::default(), Updates::default());
    let read = ReadUpdates::default();
    assert!(!read.is_stale());
    first.add();
    read.read([&first, &second, &second]);
    assert!(!read.is_stale());
    second.clone().add();
    assert!(read.is_stale());
    read.read([&first]);
    assert!(!read.is_stale());
    second.add();
    assert!(!read.is_stale());
}

#[test]
fn a_compacted_copy_reads_the_updates_on_its_own_and_a_clone_with_its_original() {
    let blas = Updates::default();
    let read = ReadUpdates::default();
    read.read([&blas]);
    let (clone, copy) = (read.clone(), read.copied());
    assert!(!copy.is_stale());
    blas.add();
    assert!(clone.is_stale() && copy.is_stale());
    assert!(read.copied().is_stale());
    read.read([&blas]);
    assert!(!clone.is_stale());
    assert!(copy.is_stale());
}

#[test]
fn the_first_position_with_another_blas_is_found_by_identity_and_not_by_count() {
    let (first, second) = (Updates::default(), Updates::default());
    let read = ReadUpdates::default();
    read.read([&first, &second]);
    assert_eq!(read.first_other([&first.clone(), &second]), None);
    assert_eq!(read.first_other([&first, &first]), Some(1));
    assert_eq!(read.first_other([&second, &first]), Some(0));
    second.add();
    assert_eq!(read.first_other([&first, &second]), None);
}
