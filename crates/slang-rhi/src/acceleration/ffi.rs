use super::{
    AccelerationStructure, AccelerationStructureBuildDesc, AccelerationStructureBuildFlags,
    AccelerationStructureBuildInputLinearSweptSpheres, AccelerationStructureBuildInputTriangles,
    AccelerationStructureBuildInputs, AccelerationStructureBuildMode,
    AccelerationStructureGeometryFlags, AccelerationStructureKind, AccelerationStructureSizes,
    LinearSweptSpheresIndexingMode, SharedState, SphereVertices,
};
use crate::buffer::{Buffer, BufferUsage};
use crate::command::CommandEncoder;
use crate::device::{Device, DeviceInfo, DeviceType};
use crate::error::{Error, ErrorKind, Operation, Result};
use crate::fake::{
    Event, FakeAccelerationStructure, Log, NativeStructureBuild, NativeTriangles, cpu_device,
    fake_buffer, fake_encoder,
};
use crate::owned::Owned;

const OPERATION: Operation = Operation::BuildAccelerationStructure;

pub(super) const SIZES: AccelerationStructureSizes = AccelerationStructureSizes {
    structure: 256,
    build_scratch: 128,
    update_scratch: 64,
};

/// The fake objects of one build, over a CPU device that no native call of the
/// build reaches.
struct Fixture {
    log: Log,
    device: Device,
    encoder: CommandEncoder,
    vertices: Buffer,
    scratch: Buffer,
}

pub(super) fn structure(log: &Log, device: &Device, size: u64) -> AccelerationStructure {
    AccelerationStructure {
        // SAFETY: the fake structure has one reference, which this adopts.
        raw: unsafe { Owned::adopt(FakeAccelerationStructure::create(log, "structure").as_ptr()) }
            .expect("not null"),
        device: device.clone(),
        kind: AccelerationStructureKind::BottomLevel,
        size,
        flags: AccelerationStructureBuildFlags::empty(),
        state: SharedState::default(),
    }
}

impl Fixture {
    fn new() -> Self {
        let log = Log::new();
        let device = cpu_device();
        Self {
            encoder: fake_encoder(&log, &device),
            vertices: fake_buffer(
                &log,
                &device,
                "vertices",
                None,
                (64, BufferUsage::ACCELERATION_STRUCTURE_BUILD_INPUT),
            ),
            scratch: fake_buffer(
                &log,
                &device,
                "scratch",
                None,
                (128, BufferUsage::UNORDERED_ACCESS),
            ),
            log,
            device,
        }
    }

    /// Records a build of three vertices into `destination` with `scratch` as
    /// a device of `info` does whose sizes are `sizes`.
    fn build_triangles(
        &self,
        destination: &AccelerationStructure,
        scratch: &Buffer,
        info: &DeviceInfo,
        sizes: Result<AccelerationStructureSizes>,
    ) -> Result<()> {
        let geometry = [
            AccelerationStructureBuildInputTriangles::new(&self.vertices, 3)
                .with_flags(AccelerationStructureGeometryFlags::OPAQUE),
        ];
        let inputs = AccelerationStructureBuildInputs::Triangles(&geometry);
        let desc = AccelerationStructureBuildDesc::new(destination, inputs, scratch)
            .with_flags(AccelerationStructureBuildFlags::PREFER_FAST_TRACE);
        self.encoder.record_build(&desc, info, |_, _| sizes)
    }

    fn builds(&self) -> Vec<Event> {
        self.log
            .events()
            .into_iter()
            .filter(|event| matches!(event, Event::BuildAccelerationStructure { .. }))
            .collect()
    }

    /// Submits what the encoder has recorded, as far as the state of the
    /// structures goes.
    fn apply(&self) {
        self.encoder.recording().take().apply();
    }
}

fn is_built(structure: &AccelerationStructure) -> bool {
    structure.state.borrow().built.is_some()
}

#[test]
fn a_build_reaches_the_encoder_with_its_inputs_destination_and_scratch() {
    let fixture = Fixture::new();
    let destination = structure(&fixture.log, &fixture.device, SIZES.structure);
    let info = DeviceInfo::offering_geometry(DeviceType::Vulkan);
    fixture
        .build_triangles(&destination, &fixture.scratch, &info, Ok(SIZES))
        .expect("a valid build");
    assert_eq!(
        fixture.builds(),
        [Event::BuildAccelerationStructure {
            object: "encoder",
            build: NativeStructureBuild {
                geometries: vec![NativeTriangles {
                    vertices: ("vertices", 0),
                    vertex_count: 3,
                    vertex_stride: 12,
                    flags: slang_rhi_sys::AccelerationStructureGeometryFlags::Opaque,
                }],
                mode: slang_rhi_sys::AccelerationStructureBuildMode::Build,
                flags: slang_rhi_sys::AccelerationStructureBuildFlags::PreferFastTrace,
                source: None,
                query_count: 0,
            },
            destination: "structure",
            scratch: ("scratch", 0),
        }]
    );
    assert!(!is_built(&destination));
    fixture.apply();
    assert!(is_built(&destination));
}

#[test]
fn an_update_queries_the_sizes_of_an_update_and_names_its_source() {
    let fixture = Fixture::new();
    let source = structure(&fixture.log, &fixture.device, SIZES.structure);
    let info = DeviceInfo::offering_geometry(DeviceType::Vulkan);
    let geometry = [AccelerationStructureBuildInputTriangles::new(
        &fixture.vertices,
        3,
    )];
    let inputs = AccelerationStructureBuildInputs::Triangles(&geometry);
    let build = AccelerationStructureBuildDesc::new(&source, inputs, &fixture.scratch)
        .with_flags(AccelerationStructureBuildFlags::ALLOW_UPDATE);
    let update = build.with_mode(AccelerationStructureBuildMode::Update { source: &source });
    let mut queries = Vec::new();
    for desc in [build, update] {
        fixture
            .encoder
            .record_build(&desc, &info, |_, update| {
                queries.push(update);
                Ok(SIZES)
            })
            .expect("a valid build");
        fixture.apply();
    }
    assert_eq!(queries, [false, true]);
    let modes: Vec<_> = fixture
        .builds()
        .into_iter()
        .filter_map(|event| match event {
            Event::BuildAccelerationStructure { build, .. } => Some((build.mode, build.source)),
            _ => None,
        })
        .collect();
    assert_eq!(
        modes,
        [
            (slang_rhi_sys::AccelerationStructureBuildMode::Build, None),
            (
                slang_rhi_sys::AccelerationStructureBuildMode::Update,
                Some("structure")
            ),
        ]
    );
}

#[test]
fn a_refused_build_reaches_neither_the_encoder_nor_the_recording() {
    let fixture = Fixture::new();
    let offered = DeviceInfo::offering_geometry(DeviceType::Vulkan);
    let destination = structure(&fixture.log, &fixture.device, SIZES.structure);
    let small = structure(&fixture.log, &fixture.device, SIZES.structure - 1);
    let small_scratch = fake_buffer(
        &fixture.log,
        &fixture.device,
        "small",
        None,
        (SIZES.build_scratch - 1, BufferUsage::UNORDERED_ACCESS),
    );
    let failed = || Error::invalid(OPERATION, "the query of the sizes failed");
    let (scratch, vertices) = (&fixture.scratch, &fixture.vertices);
    let invalid = ErrorKind::InvalidArgument;
    for (destination, scratch, info, sizes, kind, fragment) in [
        (
            &destination,
            scratch,
            fixture.device.info(),
            Ok(SIZES),
            ErrorKind::Unsupported,
            "feature AccelerationStructure,",
        ),
        (
            &destination,
            vertices,
            &offered,
            Ok(SIZES),
            invalid,
            "the scratch buffer needs the use UNORDERED_ACCESS",
        ),
        (
            &destination,
            scratch,
            &offered,
            Err(failed()),
            invalid,
            "the query of the sizes failed",
        ),
        (
            &small,
            scratch,
            &offered,
            Ok(SIZES),
            invalid,
            "the destination has 255 bytes",
        ),
        (
            &destination,
            &small_scratch,
            &offered,
            Ok(SIZES),
            invalid,
            "the scratch buffer has 127 bytes",
        ),
    ] {
        let error = fixture
            .build_triangles(destination, scratch, info, sizes)
            .expect_err(fragment);
        assert_eq!(error.kind(), kind, "{error}");
        assert_eq!(error.operation(), OPERATION, "{error}");
        assert!(error.to_string().contains(fragment), "{error}");
        assert_eq!(fixture.builds(), [], "{fragment}");
        fixture.apply();
        assert!(!is_built(destination), "{fragment}");
    }
}

#[test]
fn a_form_that_the_device_does_not_take_is_refused_before_the_encoder() {
    let fixture = Fixture::new();
    let destination = structure(&fixture.log, &fixture.device, SIZES.structure);
    // SAFETY: the fake encoder reads no vertex.
    let vertices = unsafe { SphereVertices::new(&fixture.vertices, &fixture.vertices, 2) };
    // SAFETY: the fake encoder reads no index.
    let strand = unsafe {
        AccelerationStructureBuildInputLinearSweptSpheres::new(
            vertices,
            &fixture.vertices,
            2,
            LinearSweptSpheresIndexingMode::List,
        )
    };
    let geometry = [strand];
    let desc = AccelerationStructureBuildDesc::new(
        &destination,
        AccelerationStructureBuildInputs::LinearSweptSpheres(&geometry),
        &fixture.scratch,
    );
    let info = DeviceInfo::offering_geometry(DeviceType::Cuda);
    let error = fixture
        .encoder
        .record_build(&desc, &info, |_, _| Ok(SIZES))
        .expect_err("OptiX takes no list");
    assert_eq!(error.kind(), ErrorKind::Unsupported);
    assert_eq!(error.operation(), OPERATION);
    assert_eq!(fixture.builds(), []);
    fixture.apply();
    assert!(!is_built(&destination));
}
