#[cfg(target_os = "linux")]
mod ffi {
    use std::path::PathBuf;
    use std::sync::{Mutex, PoisonError};

    use crate::error::{Error, ErrorKind};
    use crate::model::Prim;
    use crate::rules::{Action, DeclRule, MacroAction, MacroRule, RuleSet, UnnamedEnumRule};
    use crate::{Generated, generate_with};

    mod slang_rhi;

    static LIBCLANG: Mutex<()> = Mutex::new(());

    const TARGET: &str = "x86_64-unknown-linux-gnu";

    const TESTED_TARGETS: [&str; 4] = [
        "x86_64-unknown-linux-gnu",
        "x86_64-pc-windows-msvc",
        "aarch64-apple-darwin",
        "x86_64-apple-darwin",
    ];

    const PRELUDE: &str = r"#include <stddef.h>
#include <stdint.h>
typedef int32_t SlangResult;
typedef int64_t SlangInt;
struct SlangUUID
{
    uint32_t data1;
    uint16_t data2;
    uint16_t data3;
    uint8_t data4[8];
};
#define TEST_COM_INTERFACE(a, b, c, d0, d1, d2, d3, d4, d5, d6, d7) \
public: \
    static constexpr SlangUUID getTypeGuid() { return {a, b, c, d0, d1, d2, d3, d4, d5, d6, d7}; }
#define TEST_UUID TEST_COM_INTERFACE(0x11223344, 0x5566, 0x7788, {0x99, 0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0xFF, 0x00})
struct IRoot
{
    TEST_UUID
    virtual SlangResult queryInterface(SlangUUID const& uuid, void** outObject) = 0;
    virtual uint32_t release() = 0;
};
";

    const INCLUDE_ALL: &[DeclRule] = &[DeclRule {
        header: None,
        pattern: "*",
        action: Action::Include,
        reason: "a test declaration",
    }];

    const NO_MACROS: &[MacroRule] = &[MacroRule {
        header: None,
        pattern: "*",
        action: MacroAction::Exclude,
        reason: "a test macro",
    }];

    const fn rules(declarations: &'static [DeclRule], macros: &'static [MacroRule]) -> RuleSet {
        RuleSet {
            main_header: "slang.h",
            language: "c++17",
            defines: &[],
            library: "Slang",
            own_crate: "slang_compiler_sys",
            external_crate: None,
            declarations,
            macros,
            unnamed_enums: &[],
            result_type: "SlangResult",
            uuid_type: "SlangUUID",
            pointer_sized: &[("SlangInt", Prim::Isize)],
            members: None,
            templates: &[],
            uuidless: &[],
            overloads: &[],
            placeholders: &[],
            called_callbacks: &[],
            wrapped: &[],
            without_default: &[],
            initializers_in_place: false,
        }
    }

    const DEFAULT_RULES: RuleSet = rules(INCLUDE_ALL, NO_MACROS);

    struct Headers {
        dir: PathBuf,
    }

    impl Headers {
        fn new(test: &str, header: &str) -> Self {
            let dir = std::env::temp_dir()
                .join(format!("slang-bindgen-test-{}-{test}", std::process::id()));
            std::fs::create_dir_all(&dir).expect("create the header directory");
            std::fs::write(dir.join("slang.h"), format!("{PRELUDE}{header}"))
                .expect("write slang.h");
            Self { dir }
        }
    }

    impl Drop for Headers {
        fn drop(&mut self) {
            if let Err(error) = std::fs::remove_dir_all(&self.dir) {
                eprintln!("cannot remove {}: {error}", self.dir.display());
            }
        }
    }

    fn run(test: &str, header: &str, rules: &RuleSet) -> crate::Result<String> {
        run_in(test, header, rules, TARGET)
            .0
            .map(|generated| generated.bindings)
    }

    fn run_in(
        test: &str,
        header: &str,
        rules: &RuleSet,
        target: &str,
    ) -> (crate::Result<Generated>, PathBuf) {
        let _guard = LIBCLANG.lock().unwrap_or_else(PoisonError::into_inner);
        let headers = Headers::new(test, header);
        let result = generate_with(rules, &headers.dir, target);
        (result, headers.dir.clone())
    }

    fn generate_with_extra_header(
        test: &str,
        header: &str,
        extra: (&str, &str),
        rules: &RuleSet,
    ) -> String {
        let _guard = LIBCLANG.lock().unwrap_or_else(PoisonError::into_inner);
        let headers = Headers::new(test, header);
        std::fs::write(headers.dir.join(extra.0), extra.1).expect("write the extra header");
        generate_with(rules, &headers.dir, TARGET)
            .unwrap_or_else(|error| panic!("generation failed: {error}"))
            .bindings
    }

    fn generate(test: &str, header: &str) -> String {
        generate_rules(test, header, &DEFAULT_RULES)
    }

    #[test]
    fn generate_lists_no_vtable_slots_in_the_symbols_of_the_slang_headers() {
        let (generated, _) = run_in("no_slots", "", &DEFAULT_RULES, TARGET);
        let generated = generated.unwrap_or_else(|error| panic!("generation failed: {error}"));
        assert!(
            generated.bindings.contains("pub struct IRootVtbl"),
            "{}",
            generated.bindings
        );
        assert_eq!(
            generated.symbols,
            "pub(super) const C_FUNCTIONS: &[(&str, *const ())] = &[\n];\n"
        );
    }

    fn generate_rules(test: &str, header: &str, rules: &RuleSet) -> String {
        run(test, header, rules).unwrap_or_else(|error| panic!("generation failed: {error}"))
    }

    fn fail(test: &str, header: &str) -> Error {
        fail_rules(test, header, &DEFAULT_RULES)
    }

    fn fail_rules(test: &str, header: &str, rules: &RuleSet) -> Error {
        run(test, header, rules).expect_err("generation fails")
    }

    fn line_of(header: &str, needle: &str) -> u32 {
        let position = format!("{PRELUDE}{header}")
            .lines()
            .position(|line| line.contains(needle))
            .expect("the needle is in the header");
        u32::try_from(position + 1).expect("the line number fits u32")
    }

    fn assert_error(error: &Error, kind: ErrorKind, line: u32, needles: &[&str]) {
        assert_eq!(error.kind(), kind, "{error}");
        let location = error.location().expect("the error has a location");
        assert_eq!(location.file(), "slang.h", "{error}");
        assert_eq!(location.line(), line, "{error}");
        for needle in needles {
            assert!(
                error.message().contains(needle),
                "{needle:?} not in: {error}"
            );
        }
    }

    fn compact(text: &str) -> String {
        text.split_whitespace()
            .collect::<String>()
            .replace(",)", ")")
            .replace(",}", "}")
            .replace(",]", "]")
    }

    fn assert_contains(text: &str, needle: &str) {
        assert!(
            compact(text).contains(compact(needle).trim_end_matches(',')),
            "{needle}\n--- not in ---\n{text}"
        );
    }

    #[test]
    fn generate_orders_vtable_slots_after_single_and_multi_level_bases() {
        let text = generate(
            "vtable_order",
            r"
struct IMiddle : public IRoot
{
    TEST_UUID
    virtual int32_t first() = 0;
};
struct ILeaf : public IMiddle
{
    TEST_UUID
    virtual int32_t second() = 0;
    virtual void third(int32_t value) = 0;
};
",
        );
        assert_contains(
            &text,
            "pub struct IRootVtbl {
    pub queryInterface: unsafe extern \"system-unwind\" fn(
        this: *mut IRoot,
        uuid: *const SlangUUID,
        outObject: *mut *mut ::core::ffi::c_void,
    ) -> SlangResult,
    pub release: unsafe extern \"system-unwind\" fn(this: *mut IRoot) -> u32,
}",
        );
        assert_contains(
            &text,
            "pub struct IMiddleVtbl {
    pub base: IRootVtbl,
    pub first: unsafe extern \"system-unwind\" fn(this: *mut IMiddle) -> i32,
}",
        );
        assert_contains(
            &text,
            "pub struct ILeafVtbl {
    pub base: IMiddleVtbl,
    pub second: unsafe extern \"system-unwind\" fn(this: *mut ILeaf) -> i32,
    pub third: unsafe extern \"system-unwind\" fn(this: *mut ILeaf, value: i32),
}",
        );
        assert_contains(
            &text,
            "    pub unsafe fn release(this: *mut Self) -> u32 {
        unsafe { ((*(*this).vtable).base.base.release)(this.cast()) }
    }",
        );
        assert_contains(
            &text,
            "    pub unsafe fn first(this: *mut Self) -> i32 {
        unsafe { ((*(*this).vtable).base.first)(this.cast()) }
    }",
        );
        assert_contains(
            &text,
            "    pub unsafe fn third(this: *mut Self, value: i32) {
        unsafe {
            ((*(*this).vtable).third)(this, value);
        }
    }",
        );
        let leaf = text.find("impl ILeaf {").expect("thunks of ILeaf");
        let order: Vec<usize> = [
            "fn queryInterface",
            "fn release",
            "fn first",
            "fn second",
            "fn third",
        ]
        .iter()
        .map(|name| leaf + text[leaf..].find(name).expect("thunk"))
        .collect();
        assert!(order.is_sorted(), "thunks of ILeaf are out of slot order");
    }

    #[test]
    fn generate_reads_the_uuid_from_the_body_of_get_type_guid() {
        let text = generate("uuid", "");
        assert_contains(
            &text,
            "unsafe impl Interface for IRoot {
    const UUID: SlangUUID = SlangUUID {
        data1: 0x1122_3344,
        data2: 0x5566,
        data3: 0x7788,
        data4: [0x99, 0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0xFF, 0x00],
    };
}",
        );
        assert_contains(
            &text,
            "pub unsafe trait Interface {\n    const UUID: SlangUUID;\n}",
        );
    }

    #[test]
    fn generate_derives_equality_and_hash_on_the_uuid_type_only() {
        let text = generate(
            "uuid_derives",
            r"
struct Plain
{
    int32_t value;
};
",
        );
        assert_contains(
            &text,
            "#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SlangUUID {",
        );
        assert_contains(
            &text,
            "#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct Plain {",
        );
    }

    #[test]
    fn generate_maps_types_by_typedef_name() {
        let text = generate(
            "type_mapping",
            r"
typedef uint64_t Size64;
typedef SlangInt Index;
struct Mapping
{
    int8_t a;
    uint16_t b;
    int64_t c;
    size_t d;
    SlangInt e;
    Index f;
    int g;
    unsigned long long h;
    char i;
    bool j;
    double k;
    const char* l;
    void* m;
    uint8_t n[3];
};
",
        );
        assert_contains(&text, "pub struct SlangResult(pub i32);");
        assert_contains(&text, "pub type Size64 = u64;");
        assert_contains(&text, "pub type SlangInt = isize;");
        assert_contains(&text, "pub type Index = SlangInt;");
        assert_contains(
            &text,
            "pub struct Mapping {
    pub a: i8,
    pub b: u16,
    pub c: i64,
    pub d: usize,
    pub e: SlangInt,
    pub f: Index,
    pub g: ::core::ffi::c_int,
    pub h: ::core::ffi::c_ulonglong,
    pub i: ::core::ffi::c_char,
    pub j: bool,
    pub k: f64,
    pub l: *const ::core::ffi::c_char,
    pub m: *mut ::core::ffi::c_void,
    pub n: [u8; 3],
}",
        );
    }

    #[test]
    fn generate_lowers_references_to_pointers() {
        let text = generate(
            "references",
            r"
struct Pair
{
    int32_t first;
};
struct IRefs : public IRoot
{
    TEST_UUID
    virtual void read(const Pair& input, int32_t& output, const char*& text) = 0;
};
",
        );
        assert_contains(
            &text,
            "    pub read: unsafe extern \"system-unwind\" fn(
        this: *mut IRefs,
        input: *const Pair,
        output: *mut i32,
        text: *mut *const ::core::ffi::c_char,
    ),",
        );
    }

    #[test]
    fn generate_maps_callbacks_to_optional_c_function_pointers() {
        let text = generate(
            "callbacks",
            r#"
typedef void (*Callback)(const char* message, void* userData);
struct Holder
{
    Callback callback;
    int32_t (*inline_pointer)(int32_t);
};
extern "C" void setCallback(Callback callback, void* userData);
"#,
        );
        assert_contains(
            &text,
            "pub type Callback =\n    Option<unsafe extern \"C\" fn(*const ::core::ffi::c_char, *mut ::core::ffi::c_void)>;",
        );
        assert_contains(&text, "pub callback: Callback,");
        assert_contains(
            &text,
            "pub inline_pointer: Option<unsafe extern \"C\" fn(i32) -> i32>,",
        );
        assert_contains(
            &text,
            "unsafe extern \"C-unwind\" {\n    pub fn setCallback(callback: Callback, userData: *mut ::core::ffi::c_void);\n}",
        );
    }

    #[test]
    fn generate_emits_enumerations_as_integer_newtypes() {
        const RULES: RuleSet = RuleSet {
            unnamed_enums: &[UnnamedEnumRule {
                header: "slang.h",
                enumerator: "LOOSE_B",
                typedef: "LooseFlags",
                reason: "the test flags",
            }],
            ..DEFAULT_RULES
        };
        let text = generate_rules(
            "enumerations",
            r"
enum Fixed : uint8_t
{
    FIXED_A = 1,
    FIXED_B = 200,
};
enum class Scoped
{
    Minus = -1,
    Plus = 1,
};
enum Unfixed
{
    UNFIXED_A = 1,
    UNFIXED_B = 0x7FFFFFFF,
};
enum Negative
{
    NEGATIVE_A = -5,
};
typedef uint16_t LooseFlags;
enum
{
    LOOSE_A = 4,
    LOOSE_B = 0x8000,
};
",
            &RULES,
        );
        assert_contains(
            &text,
            "#[repr(transparent)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Fixed(pub u8);

impl Fixed {
    pub const FIXED_A: Self = Self(1);
    pub const FIXED_B: Self = Self(200);
}",
        );
        assert_contains(&text, "pub struct Scoped(pub ::core::ffi::c_int);");
        assert_contains(&text, "    pub const Minus: Self = Self(-1);");
        assert_contains(&text, "pub struct Unfixed(pub u32);");
        assert_contains(
            &text,
            "    pub const UNFIXED_B: Self = Self(2_147_483_647);",
        );
        assert_contains(&text, "pub struct Negative(pub i32);");
        assert_contains(&text, "pub type LooseFlags = u16;");
        assert_contains(&text, "pub const LOOSE_A: LooseFlags = 4;");
        assert_contains(&text, "pub const LOOSE_B: LooseFlags = 32_768;");
        assert!(!text.contains("pub enum"), "a Rust enum was generated");
    }

    #[test]
    fn generate_evaluates_result_codes_and_allowed_macros_only() {
        const MACROS: &[MacroRule] = &[
            MacroRule {
                header: None,
                pattern: "SLANG_OK",
                action: MacroAction::ResultCode,
                reason: "a result code",
            },
            MacroRule {
                header: None,
                pattern: "SLANG_E_*",
                action: MacroAction::ResultCode,
                reason: "a result code",
            },
            MacroRule {
                header: None,
                pattern: "TEST_SIZE",
                action: MacroAction::Constant(Prim::Usize),
                reason: "a size sentinel",
            },
            MacroRule {
                header: None,
                pattern: "TEST_FACILITY",
                action: MacroAction::Constant(Prim::I32),
                reason: "a facility",
            },
            MacroRule {
                header: None,
                pattern: "*",
                action: MacroAction::Exclude,
                reason: "a platform macro",
            },
        ];
        const RULES: RuleSet = rules(INCLUDE_ALL, MACROS);
        let text = generate_rules(
            "macros",
            r"
#define TEST_MAKE_ERROR(facility, code) ((int32_t)(((uint32_t)1 << 31) | ((facility) << 16) | (code)))
#define TEST_FACILITY 7
#define SLANG_OK 0
#define SLANG_E_FAIL TEST_MAKE_ERROR(0, 0x4005)
#define SLANG_E_INVALID_ARG TEST_MAKE_ERROR(TEST_FACILITY, 0x57)
#define TEST_SIZE (~size_t(0))
#define TEST_PLATFORM 1
",
            &RULES,
        );
        assert_contains(
            &text,
            "#[repr(transparent)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SlangResult(pub i32);

impl SlangResult {
    pub const SLANG_OK: Self = Self(0);
    pub const SLANG_E_FAIL: Self = Self(-2_147_467_259);
    pub const SLANG_E_INVALID_ARG: Self = Self(-2_147_024_809);
}",
        );
        assert_contains(&text, "pub const TEST_FACILITY: i32 = 7;");
        assert_contains(
            &text,
            "pub const TEST_SIZE: usize = 18_446_744_073_709_551_615;",
        );
        assert!(
            !text.contains("TEST_PLATFORM"),
            "an excluded macro was generated"
        );
    }

    #[test]
    fn generate_reproduces_default_member_initializers() {
        let text = generate(
            "defaults",
            r"
enum class Mode : int32_t
{
    Off = 0,
    On = 2,
};
struct Inner
{
    int32_t level = 3;
};
struct Desc
{
    size_t structureSize = sizeof(Desc);
    const char* name = nullptr;
    void* data = nullptr;
    SlangInt line = -1;
    Mode mode = Mode::On;
    bool enabled = true;
    uint32_t reserved[4] = {};
    uint32_t plain;
    Inner inner;
};
struct Plain
{
    int32_t value;
};
",
        );
        assert_contains(
            &text,
            "impl Default for Desc {
    fn default() -> Self {
        Self {
            structureSize: 64,
            name: ::core::ptr::null(),
            data: ::core::ptr::null_mut(),
            line: -1,
            mode: Mode(2),
            enabled: true,
            reserved: [0; 4],
            plain: 0,
            inner: Inner::default(),
        }
    }
}",
        );
        assert_contains(&text, "impl Default for Inner {");
        assert!(
            !text.contains("impl Default for Plain"),
            "Plain has no initializers"
        );
    }

    #[test]
    fn generate_declares_opaque_handles_and_c_functions() {
        let text = generate(
            "opaque",
            r#"
typedef struct Handle Handle;
extern "C" Handle* openHandle(const char* path);
"#,
        );
        assert_contains(
            &text,
            "#[repr(C)]
#[derive(Debug)]
pub struct Handle {
    _data: [u8; 0],
    _marker: ::core::marker::PhantomData<(*mut u8, ::core::marker::PhantomPinned)>,
}",
        );
        assert!(
            !text.contains("pub type Handle"),
            "a same-name typedef was emitted"
        );
        assert_contains(
            &text,
            "    pub fn openHandle(path: *const ::core::ffi::c_char) -> *mut Handle;",
        );
    }

    #[test]
    fn generate_asserts_size_alignment_and_field_offsets() {
        let text = generate(
            "layout",
            r"
struct Padded
{
    uint8_t small;
    uint64_t large;
    uint16_t tail;
};
",
        );
        assert_contains(
            &text,
            "const _: () = {
    assert!(size_of::<Padded>() == 24);
    assert!(align_of::<Padded>() == 8);
    assert!(::core::mem::offset_of!(Padded, small) == 0);
    assert!(::core::mem::offset_of!(Padded, large) == 8);
    assert!(::core::mem::offset_of!(Padded, tail) == 16);
};",
        );
        assert_contains(
            &text,
            "#[cfg(not(target_pointer_width = \"64\"))]\ncompile_error!(",
        );
    }

    #[test]
    fn generate_emits_unions_and_anonymous_members() {
        let text = generate(
            "unions",
            r"
struct Argument
{
    int32_t kind;
    union
    {
        void* pointer;
        int64_t number;
    };
};
",
        );
        assert_contains(
            &text,
            "pub union Argument_anon0 {
    pub pointer: *mut ::core::ffi::c_void,
    pub number: i64,
}",
        );
        assert_contains(&text, "    pub anon0: Argument_anon0,");
        assert_contains(&text, "impl ::core::fmt::Debug for Argument_anon0 {");
        assert_contains(
            &text,
            "assert!(::core::mem::offset_of!(Argument, anon0) == 8);",
        );
    }

    #[test]
    fn generate_keeps_the_name_and_initializer_of_a_field_whose_type_has_no_name() {
        let text = generate(
            "named_field_of_unnamed_type",
            r"
struct Holder
{
    int32_t kind;
    struct
    {
        int32_t x;
    } point = {};
};
",
        );
        assert_contains(
            &text,
            "pub struct Holder {\n    pub kind: i32,\n    pub point: Holder_anon0,\n}",
        );
        assert_contains(&text, "pub struct Holder_anon0 {\n    pub x: i32,\n}");
        assert_contains(&text, "point: Holder_anon0 { x: 0 },");
        assert_contains(
            &text,
            "assert!(::core::mem::offset_of!(Holder, point) == 4);",
        );
    }

    #[test]
    fn generate_emits_excluded_types_used_through_pointers_as_opaque_types() {
        const DECLARATIONS: &[DeclRule] = &[
            DeclRule {
                header: Some("slang.h"),
                pattern: "IHidden",
                action: Action::Exclude,
                reason: "a deprecated interface",
            },
            DeclRule {
                header: None,
                pattern: "*",
                action: Action::Include,
                reason: "a test declaration",
            },
        ];
        const RULES: RuleSet = rules(DECLARATIONS, NO_MACROS);
        let text = generate_rules(
            "excluded_opaque",
            r"
struct IHidden : public IRoot
{
    TEST_UUID
    virtual void hidden() = 0;
};
struct IVisible : public IRoot
{
    TEST_UUID
    virtual SlangResult create(IHidden** outHidden) = 0;
    virtual void deprecated() = 0;
};
",
            &RULES,
        );
        assert_contains(&text, "pub struct IHidden {\n    _data: [u8; 0],");
        assert!(
            !text.contains("IHiddenVtbl"),
            "the excluded interface has a vtable"
        );
        assert_contains(&text, "outHidden: *mut *mut IHidden)");
        assert_contains(
            &text,
            "pub deprecated: unsafe extern \"system-unwind\" fn(this: *mut IVisible),",
        );
    }

    #[test]
    fn generate_emits_a_struct_whose_typedef_precedes_its_definition() {
        let text = generate(
            "typedef_before_definition",
            r"
typedef struct Later Later;
struct Later
{
    int32_t value;
};
",
        );
        assert_contains(&text, "pub struct Later {\n    pub value: i32,\n}");
        assert!(
            !text.contains("pub type Later"),
            "the typedef is emitted: {text}"
        );
    }

    #[test]
    fn generate_accepts_a_canonical_type_difference_behind_a_typedef() {
        let text = generate(
            "canonical_difference",
            r"
typedef int64_t Wide;
typedef size_t Count;
",
        );
        assert_contains(&text, "pub type Wide = i64;");
        assert_contains(&text, "pub type Count = usize;");
    }

    #[test]
    fn generate_is_deterministic() {
        let header = r"
struct IOther : public IRoot
{
    TEST_UUID
    virtual void act(int32_t value) = 0;
};
";
        let (first, first_dir) = run_in("deterministic_first", header, &DEFAULT_RULES, TARGET);
        let (second, _) = run_in("deterministic_second", header, &DEFAULT_RULES, TARGET);
        let first = first.unwrap_or_else(|error| panic!("generation failed: {error}"));
        let second = second.unwrap_or_else(|error| panic!("generation failed: {error}"));
        assert_eq!(first, second);
        let temp_dir = std::env::temp_dir();
        for path in [
            first_dir.to_string_lossy(),
            temp_dir.to_string_lossy(),
            env!("CARGO_MANIFEST_DIR").into(),
            "slang-bindgen-test".into(),
        ] {
            for (file, text) in [("bindings", &first.bindings), ("symbols", &first.symbols)] {
                assert!(
                    !text.contains(path.as_ref()),
                    "{file} contains the path {path}"
                );
            }
        }
    }

    const PORTABLE_HEADER: &str = r#"
typedef int64_t Wide;
typedef size_t Count;
enum Unfixed { UnfixedA = 1, UnfixedB = 2 };
struct Desc
{
    Count size = sizeof(Desc);
    Wide value;
    const char* name;
};
struct IOther : public IRoot
{
    TEST_UUID
    virtual SlangResult act(Desc const& desc, Wide* out) = 0;
};
extern "C" SlangResult make(const Desc* desc, IOther** out);
"#;

    #[test]
    fn generate_writes_the_same_text_for_every_tested_target() {
        let mut generated = Vec::new();
        for target in TESTED_TARGETS {
            let (result, _) = run_in(
                &format!("portable_{target}"),
                PORTABLE_HEADER,
                &DEFAULT_RULES,
                target,
            );
            generated.push((
                target,
                result.unwrap_or_else(|error| panic!("generation for {target} failed: {error}")),
            ));
        }
        let (first_target, first) = &generated[0];
        for (target, other) in &generated[1..] {
            assert_eq!(
                first, other,
                "the text for {target} differs from the text for {first_target}"
            );
        }
        assert_contains(&first.bindings, "pub struct Unfixed(pub u32);");
        assert_contains(&first.bindings, "pub type Wide = i64;");
        assert_contains(&first.bindings, "pub type Count = usize;");
    }

    #[test]
    fn generate_parses_for_a_64_bit_target_that_is_not_tested() {
        let (tested, _) = run_in("portable_tested", PORTABLE_HEADER, &DEFAULT_RULES, TARGET);
        let (untested, _) = run_in(
            "portable_untested",
            PORTABLE_HEADER,
            &DEFAULT_RULES,
            "aarch64-unknown-linux-gnu",
        );
        assert_eq!(
            untested.unwrap_or_else(|error| panic!("generation failed: {error}")),
            tested.unwrap_or_else(|error| panic!("generation failed: {error}"))
        );
    }

    #[test]
    fn generate_follows_the_target_of_the_parse() {
        let header = r"
struct Differs
{
    int32_t first;
#ifdef _WIN32
    int32_t second;
#endif
};
";
        let (linux, _) = run_in("linux_layout", header, &DEFAULT_RULES, TARGET);
        let (windows, _) = run_in(
            "windows_layout",
            header,
            &DEFAULT_RULES,
            "x86_64-pc-windows-msvc",
        );
        let linux = linux
            .unwrap_or_else(|error| panic!("generation failed: {error}"))
            .bindings;
        let windows = windows
            .unwrap_or_else(|error| panic!("generation failed: {error}"))
            .bindings;
        assert_contains(&linux, "assert!(size_of::<Differs>() == 4);");
        assert!(!linux.contains("pub second"), "{linux}");
        assert_contains(&windows, "assert!(size_of::<Differs>() == 8);");
        assert_contains(&windows, "pub second: i32");
    }

    #[test]
    fn generate_fails_for_a_target_that_libclang_does_not_know() {
        for target in ["notanarch-unknown-unknown", "notanarch-unknown-linux-gnu"] {
            let (result, _) = run_in("unknown_target", "", &DEFAULT_RULES, target);
            let error = result.expect_err("an unknown target is refused");
            assert_eq!(error.kind(), ErrorKind::Target, "{error}");
            assert!(
                error.message().contains(&format!(
                    "libclang cannot parse slang.h for target {target}, which it does when it does not accept the target triple"
                )),
                "{error}"
            );
        }
    }

    #[test]
    fn generate_fails_without_the_main_header() {
        let _guard = LIBCLANG.lock().unwrap_or_else(PoisonError::into_inner);
        let headers = Headers::new("no_main_header", "");
        std::fs::remove_file(headers.dir.join("slang.h")).expect("remove slang.h");
        let error = generate_with(&DEFAULT_RULES, &headers.dir, TARGET)
            .expect_err("a missing main header is refused");
        assert_eq!(error.kind(), ErrorKind::Io, "{error}");
        assert!(
            error.message().starts_with("cannot read the main header "),
            "{error}"
        );
        assert!(std::error::Error::source(&error).is_some(), "{error}");
    }

    #[test]
    fn generate_writes_no_comment_and_no_inner_attribute() {
        let (result, _) = run_in("no_comment", PORTABLE_HEADER, &DEFAULT_RULES, TARGET);
        let generated = result.unwrap_or_else(|error| panic!("generation failed: {error}"));
        for (file, text) in [
            ("bindings", &generated.bindings),
            ("symbols", &generated.symbols),
        ] {
            assert!(!text.contains("//"), "{file} holds a comment:\n{text}");
            assert!(!text.contains("/*"), "{file} holds a comment:\n{text}");
            assert!(
                !text.contains("#!"),
                "{file} holds an inner attribute:\n{text}"
            );
        }
        assert!(
            generated.bindings.starts_with(
                "#[cfg(not(target_pointer_width = \"64\"))]\ncompile_error!(\"the Slang bindings support only 64-bit targets\");\n"
            ),
            "{}",
            generated.bindings
        );
    }

    #[test]
    fn generate_lists_every_c_function_with_its_address_in_declaration_order() {
        let header = "\nextern \"C\" int32_t second(int32_t value);\nextern \"C\" void type();\nextern \"C\" void first();\n";
        let generated = run_in("symbols", header, &DEFAULT_RULES, TARGET)
            .0
            .unwrap_or_else(|error| panic!("generation failed: {error}"));
        assert_eq!(
            generated.symbols,
            "pub(super) const C_FUNCTIONS: &[(&str, *const ())] = &[\n    (\"second\", slang_compiler_sys::second as *const ()),\n    (\"type\", slang_compiler_sys::r#type as *const ()),\n    (\"first\", slang_compiler_sys::first as *const ()),\n];\n"
        );
        assert_contains(&generated.bindings, "pub fn r#type();");
    }

    #[test]
    fn generate_without_c_functions_writes_an_empty_list() {
        let generated = run_in("no_symbols", "", &DEFAULT_RULES, TARGET)
            .0
            .unwrap_or_else(|error| panic!("generation failed: {error}"));
        assert_contains(
            &generated.symbols,
            "pub(super) const C_FUNCTIONS: &[(&str, *const ())] = &[];\n",
        );
    }

    #[test]
    fn generate_fails_on_an_error_diagnostic() {
        let header = "\n#include <missing_header.h>\n";
        let error = fail("diagnostic", header);
        assert_error(
            &error,
            ErrorKind::Diagnostic,
            line_of(header, "missing_header"),
            &["x86_64-unknown-linux-gnu", "missing_header.h"],
        );
    }

    #[test]
    fn generate_fails_on_a_declaration_that_matches_no_rule() {
        const DECLARATIONS: &[DeclRule] = &[
            DeclRule {
                header: Some("slang.h"),
                pattern: "Slang*",
                action: Action::Include,
                reason: "a test declaration",
            },
            DeclRule {
                header: Some("slang.h"),
                pattern: "IRoot",
                action: Action::Include,
                reason: "a test declaration",
            },
        ];
        const RULES: RuleSet = rules(DECLARATIONS, NO_MACROS);
        let header = "\nstruct Unknown\n{\n    int32_t value;\n};\n";
        let error = fail_rules("unmatched_declaration", header, &RULES);
        assert_error(
            &error,
            ErrorKind::UnmatchedDeclaration,
            line_of(header, "struct Unknown"),
            &["match no rule", "Unknown (slang.h:"],
        );
    }

    #[test]
    fn generate_fails_on_a_macro_that_matches_no_rule() {
        const MACROS: &[MacroRule] = &[MacroRule {
            header: None,
            pattern: "TEST_*",
            action: MacroAction::Exclude,
            reason: "a test macro",
        }];
        const RULES: RuleSet = rules(INCLUDE_ALL, MACROS);
        let header = "\n#define NEW_MACRO 5\n";
        let error = fail_rules("unmatched_macro", header, &RULES);
        assert_error(
            &error,
            ErrorKind::UnmatchedDeclaration,
            line_of(header, "NEW_MACRO"),
            &["macro NEW_MACRO"],
        );
    }

    const TYPED_MACROS: &[MacroRule] = &[
        MacroRule {
            header: None,
            pattern: "TEST_VALUE",
            action: MacroAction::Constant(Prim::I32),
            reason: "a typed test constant",
        },
        MacroRule {
            header: None,
            pattern: "*",
            action: MacroAction::Exclude,
            reason: "a test macro",
        },
    ];

    #[test]
    fn generate_fails_on_a_macro_that_is_not_a_constant_expression() {
        const RULES: RuleSet = rules(INCLUDE_ALL, TYPED_MACROS);
        let header = "\nextern \"C\" int32_t compute();\n#define TEST_VALUE compute()\n";
        let error = fail_rules("macro_not_constant", header, &RULES);
        assert_error(
            &error,
            ErrorKind::Evaluation,
            line_of(header, "#define TEST_VALUE"),
            &[
                "cannot evaluate macro TEST_VALUE",
                "a typed test constant",
                "x86_64-unknown-linux-gnu",
            ],
        );
    }

    #[test]
    fn generate_fails_on_a_macro_value_that_does_not_fit_its_type() {
        const RULES: RuleSet = rules(INCLUDE_ALL, TYPED_MACROS);
        let header = "\n#define TEST_VALUE 0x100000000\n";
        let error = fail_rules("macro_too_large", header, &RULES);
        assert_error(
            &error,
            ErrorKind::Evaluation,
            line_of(header, "#define TEST_VALUE"),
            &[
                "macro TEST_VALUE",
                "4294967296, which does not fit its type",
            ],
        );
    }

    #[test]
    fn generate_fails_on_an_initializer_that_cannot_be_evaluated() {
        let header = "\nextern \"C\" int32_t compute();\nstruct Desc\n{\n    int32_t value = compute();\n};\n";
        let error = fail("initializer_not_constant", header);
        assert_error(
            &error,
            ErrorKind::Evaluation,
            line_of(header, "int32_t value"),
            &["cannot evaluate the default member initializer of Desc::value"],
        );
    }

    #[test]
    fn generate_refuses_an_aggregate_parameter_passed_by_value() {
        let header =
            "\nstruct Pair\n{\n    int32_t a;\n};\nextern \"C\" void takePair(Pair pair);\n";
        let error = fail("by_value_parameter", header);
        assert_error(
            &error,
            ErrorKind::Unsupported,
            line_of(header, "takePair"),
            &[
                "parameter pair of function takePair",
                "aggregate Pair by value",
            ],
        );
    }

    #[test]
    fn generate_refuses_an_aggregate_returned_by_value_from_a_method() {
        let header = r"
struct Pair
{
    int32_t a;
};
struct IReturns : public IRoot
{
    TEST_UUID
    virtual Pair makePair() = 0;
};
";
        let error = fail("by_value_return", header);
        assert_error(
            &error,
            ErrorKind::Unsupported,
            line_of(header, "makePair"),
            &[
                "the return value of method IReturns::makePair",
                "aggregate Pair by value",
            ],
        );
    }

    #[test]
    fn generate_refuses_a_variadic_function() {
        let header = "\nextern \"C\" void logf(const char* format, ...);\n";
        let error = fail("variadic", header);
        assert_error(
            &error,
            ErrorKind::Unsupported,
            line_of(header, "logf"),
            &["function logf is variadic"],
        );
    }

    #[test]
    fn generate_refuses_an_interface_with_two_bases() {
        let header = r"
struct IOther
{
    TEST_UUID
    virtual void other() = 0;
};
struct IBoth : public IRoot, public IOther
{
    TEST_UUID
};
";
        let error = fail("multiple_bases", header);
        assert_error(
            &error,
            ErrorKind::Unsupported,
            line_of(header, "struct IBoth"),
            &["interface IBoth has 2 base classes"],
        );
    }

    #[test]
    fn generate_refuses_an_interface_whose_uuid_is_not_eleven_integers() {
        let header = r"
struct IOdd : public IRoot
{
    static SlangUUID getTypeGuid()
    {
        SlangUUID uuid = {};
        return uuid;
    }
    virtual void act() = 0;
};
";
        let error = fail("uuid_unreadable", header);
        assert_error(
            &error,
            ErrorKind::Unsupported,
            line_of(header, "struct IOdd"),
            &[
                "cannot read the UUID of interface IOdd from the body of getTypeGuid as eleven integers",
            ],
        );
    }

    #[test]
    fn generate_refuses_an_interface_that_derives_from_an_excluded_interface() {
        const DECLARATIONS: &[DeclRule] = &[
            DeclRule {
                header: Some("slang.h"),
                pattern: "IHidden",
                action: Action::Exclude,
                reason: "a deprecated interface",
            },
            DeclRule {
                header: None,
                pattern: "*",
                action: Action::Include,
                reason: "a test declaration",
            },
        ];
        const RULES: RuleSet = rules(DECLARATIONS, NO_MACROS);
        let header = r"
struct IHidden : public IRoot
{
    TEST_UUID
    virtual void hidden() = 0;
};
struct IChild : public IHidden
{
    TEST_UUID
    virtual void act() = 0;
};
";
        let error = fail_rules("base_excluded", header, &RULES);
        assert_error(
            &error,
            ErrorKind::Unsupported,
            line_of(header, "struct IChild"),
            &["interface IChild derives from IHidden, which a rule excludes"],
        );
    }

    #[test]
    fn generate_refuses_an_interface_that_derives_from_a_class_that_is_not_an_interface() {
        let header = r"
struct Plain
{
    int32_t value;
};
struct IChild : public Plain
{
    TEST_UUID
    virtual void act() = 0;
};
";
        let error = fail("base_not_interface", header);
        assert_error(
            &error,
            ErrorKind::Unsupported,
            line_of(header, "struct IChild"),
            &["interface IChild derives from Plain, which is not an included interface"],
        );
    }

    #[test]
    fn generate_refuses_an_overloaded_method() {
        let header = r"
struct IOverloads : public IRoot
{
    TEST_UUID
    virtual void set(int32_t value) = 0;
    virtual void set(const char* value) = 0;
};
";
        let error = fail("overload", header);
        assert_error(
            &error,
            ErrorKind::Unsupported,
            line_of(header, "set(const char"),
            &["method IOverloads::set overloads or overrides"],
        );
    }

    #[test]
    fn generate_refuses_a_method_that_is_not_pure_virtual() {
        let header = r"
struct IImpure : public IRoot
{
    TEST_UUID
    virtual void act() {}
};
";
        let error = fail("not_pure", header);
        assert_error(
            &error,
            ErrorKind::Unsupported,
            line_of(header, "act()"),
            &["method IImpure::act is not pure virtual"],
        );
    }

    #[test]
    fn generate_refuses_a_method_with_another_calling_convention() {
        let header = r"
#if defined(__linux__) && defined(__x86_64__)
#define TEST_ODD_CALL __attribute__((ms_abi))
#else
#define TEST_ODD_CALL
#endif
struct IConvention : public IRoot
{
    TEST_UUID
    virtual void normal() = 0;
    virtual void TEST_ODD_CALL odd() = 0;
};
";
        let error = fail("calling_convention", header);
        assert_error(
            &error,
            ErrorKind::Unsupported,
            line_of(header, "odd()"),
            &[
                "method IConvention::odd uses the calling convention",
                "on target x86_64-unknown-linux-gnu",
                "differs from the C calling convention",
            ],
        );
    }

    #[test]
    fn generate_refuses_an_included_function_with_cxx_linkage() {
        let header = "\nvoid mangled(int32_t value);\n";
        let error = fail("cxx_linkage", header);
        assert_error(
            &error,
            ErrorKind::Unsupported,
            line_of(header, "mangled"),
            &["function mangled has C++ linkage"],
        );
    }

    #[test]
    fn generate_refuses_an_included_inline_function() {
        let header = "\nextern \"C\" inline int32_t helper() { return 1; }\n";
        let error = fail("inline_function", header);
        assert_error(
            &error,
            ErrorKind::Unsupported,
            line_of(header, "helper"),
            &["function helper is defined inline"],
        );
    }

    #[test]
    fn generate_refuses_an_excluded_type_used_by_value() {
        const DECLARATIONS: &[DeclRule] = &[
            DeclRule {
                header: Some("slang.h"),
                pattern: "Hidden",
                action: Action::Exclude,
                reason: "a hidden test struct",
            },
            DeclRule {
                header: None,
                pattern: "*",
                action: Action::Include,
                reason: "a test declaration",
            },
        ];
        const RULES: RuleSet = rules(DECLARATIONS, NO_MACROS);
        let header =
            "\nstruct Hidden\n{\n    int32_t a;\n};\nstruct Shown\n{\n    Hidden hidden;\n};\n";
        let error = fail_rules("excluded_by_value", header, &RULES);
        assert_error(
            &error,
            ErrorKind::Unsupported,
            line_of(header, "Hidden hidden"),
            &[
                "field Shown::hidden uses Hidden by value",
                "a hidden test struct",
            ],
        );
    }

    #[test]
    fn generate_refuses_a_bit_field() {
        let header = "\nstruct Bits\n{\n    uint32_t low : 8;\n    uint32_t high : 24;\n};\n";
        let error = fail("bit_field", header);
        assert_error(
            &error,
            ErrorKind::Unsupported,
            line_of(header, "low : 8"),
            &["field Bits::low is a bit-field"],
        );
    }

    #[test]
    fn generate_refuses_an_empty_record() {
        let header = "\nstruct Empty\n{\n};\n";
        let error = fail("empty_record", header);
        assert_error(
            &error,
            ErrorKind::Unsupported,
            line_of(header, "struct Empty"),
            &["record Empty has no fields"],
        );
    }

    #[test]
    fn generate_refuses_an_anonymous_record_outside_a_record() {
        let header = "\nstatic union\n{\n    int32_t number;\n    float real;\n};\n";
        let error = fail("anonymous_outside", header);
        assert_error(
            &error,
            ErrorKind::Unsupported,
            line_of(header, "static union"),
            &["is an anonymous record outside a record, which the bindings cannot express"],
        );
    }

    #[test]
    fn generate_refuses_a_class_with_virtual_methods_and_no_uuid() {
        let header = "\nstruct Virtual\n{\n    virtual void act() = 0;\n};\n";
        let error = fail("virtual_without_uuid", header);
        assert_error(
            &error,
            ErrorKind::Unsupported,
            line_of(header, "struct Virtual"),
            &[
                "Virtual is a class with virtual methods and no UUID, which the bindings cannot express",
            ],
        );
    }

    #[test]
    fn generate_refuses_a_variable_that_is_not_a_compile_time_constant() {
        let header = "\nextern \"C\" int32_t counter;\n";
        let error = fail("mutable_variable", header);
        assert_error(
            &error,
            ErrorKind::Unsupported,
            line_of(header, "counter"),
            &[
                "counter is a variable that is not a compile-time constant, which the bindings cannot express",
            ],
        );
    }

    #[test]
    fn generate_refuses_a_declaration_of_another_kind() {
        let header = "\ntemplate <typename T>\nstruct Box\n{\n    T value;\n};\n";
        let error = fail("template", header);
        assert_error(
            &error,
            ErrorKind::Unsupported,
            line_of(header, "struct Box"),
            &["Box is a declaration of kind ClassTemplate, which the bindings cannot express"],
        );
    }

    #[test]
    fn generate_refuses_an_interface_with_a_data_member() {
        let header = r"
struct IData : public IRoot
{
    TEST_UUID
    int32_t count;
};
";
        let error = fail("interface_data_member", header);
        assert_error(
            &error,
            ErrorKind::Unsupported,
            line_of(header, "struct IData"),
            &["interface IData has a data member"],
        );
    }

    #[test]
    fn generate_refuses_an_interface_with_a_virtual_destructor() {
        let header = r"
struct IDestroyed : public IRoot
{
    TEST_UUID
    virtual ~IDestroyed() = 0;
};
";
        let error = fail("virtual_destructor", header);
        assert_error(
            &error,
            ErrorKind::Unsupported,
            line_of(header, "struct IDestroyed"),
            &["interface IDestroyed has a virtual destructor"],
        );
    }

    #[test]
    fn generate_refuses_a_record_with_a_base_class() {
        let header = r"
struct Base
{
    int32_t a;
};
struct Derived : public Base
{
    int32_t b;
};
";
        let error = fail("record_base", header);
        assert_error(
            &error,
            ErrorKind::Unsupported,
            line_of(header, "struct Derived"),
            &["record Derived has a base class"],
        );
    }

    #[test]
    fn generate_refuses_a_default_member_initializer_in_a_union() {
        let header = r"
union Choice
{
    int32_t whole = 1;
    float part;
};
";
        let error = fail("union_initializer", header);
        assert_error(
            &error,
            ErrorKind::Unsupported,
            line_of(header, "int32_t whole"),
            &["field Choice::whole has a default member initializer in a union"],
        );
    }

    #[test]
    fn generate_refuses_a_default_member_initializer_in_an_unnamed_record() {
        let header = r"
struct Outer
{
    struct
    {
        int32_t x = 1;
    };
};
";
        let error = fail("unnamed_record_initializer", header);
        assert_error(
            &error,
            ErrorKind::Unsupported,
            line_of(header, "int32_t x"),
            &[
                "cannot evaluate the default member initializer of Outer::(anonymous 0)::x, because the record has no name",
            ],
        );
    }

    #[test]
    fn generate_refuses_an_array_parameter() {
        let header = "\nextern \"C\" void takeArray(int32_t values[4]);\n";
        let error = fail("array_parameter", header);
        assert_error(
            &error,
            ErrorKind::Unsupported,
            line_of(header, "takeArray"),
            &["parameter values of function takeArray is an array, which C passes as a pointer"],
        );
    }

    #[test]
    fn generate_refuses_void_outside_a_pointer() {
        let header = "\ntypedef void Nothing;\n";
        let error = fail("void_outside_pointer", header);
        assert_error(
            &error,
            ErrorKind::Unsupported,
            line_of(header, "typedef void Nothing"),
            &["typedef Nothing has the type void outside a pointer"],
        );
    }

    #[test]
    fn generate_refuses_two_items_with_the_same_rust_name() {
        let header = "\nnamespace first\n{\nstruct Twin\n{\n    int32_t a;\n};\n}\nstruct Twin\n{\n    int32_t b;\n};\n";
        let error = fail("name_collision", header);
        let second = line_of(header, "int32_t b") - 2;
        assert_error(
            &error,
            ErrorKind::NameConflict,
            second,
            &["Twin and first::Twin", "would both have the Rust name Twin"],
        );
    }

    #[test]
    fn generate_fails_without_the_header_directory() {
        let missing = std::env::temp_dir().join("slang-bindgen-test-no-such-directory");
        let error = generate_with(&DEFAULT_RULES, &missing, TARGET)
            .expect_err("a missing directory is refused");
        assert_eq!(error.kind(), ErrorKind::Io);
        assert!(error.message().contains("no-such-directory"), "{error}");
    }

    #[test]
    fn generate_fails_on_an_enumerator_outside_the_underlying_type() {
        let header = "\nenum Letter : char\n{\n    LETTER_NEGATIVE = -1,\n};\n";
        let error = fail("enumerator_range", header);
        assert_error(
            &error,
            ErrorKind::Evaluation,
            line_of(header, "enum Letter"),
            &[
                "enumerator Letter::LETTER_NEGATIVE has the value -1",
                "does not fit the underlying type of the enumeration",
            ],
        );
    }

    #[test]
    fn generate_refuses_nullptr_on_a_field_that_is_not_a_pointer() {
        let header = r"
struct FromNull
{
    FromNull(decltype(nullptr)) {}
    int32_t value;
};
struct Holder
{
    FromNull wrapped = nullptr;
};
";
        let error = fail("nullptr_not_pointer", header);
        assert_error(
            &error,
            ErrorKind::Unsupported,
            line_of(header, "FromNull wrapped"),
            &["field Holder::wrapped is initialized with nullptr but is not a pointer"],
        );
    }

    #[test]
    fn generate_fails_on_a_constant_without_a_value() {
        let header = "\nextern const int32_t kExternal;\n";
        let error = fail("constant_without_value", header);
        assert_error(
            &error,
            ErrorKind::Evaluation,
            line_of(header, "kExternal"),
            &["cannot evaluate the constant kExternal"],
        );
    }

    #[test]
    fn generate_refuses_a_pointer_sized_typedef_of_a_type_that_is_not_an_integer() {
        const RULES: RuleSet = RuleSet {
            pointer_sized: &[("SlangInt", Prim::Isize), ("Ratio", Prim::Isize)],
            ..DEFAULT_RULES
        };
        let header = "\ntypedef double Ratio;\n";
        let error = fail_rules("pointer_sized_float", header, &RULES);
        assert_error(
            &error,
            ErrorKind::Unsupported,
            line_of(header, "Ratio"),
            &["typedef Ratio is mapped to isize but is not an integer type"],
        );
    }

    #[test]
    fn generate_refuses_a_non_finite_floating_point_initializer() {
        for (test, value) in [
            ("infinite_initializer", "__builtin_inf()"),
            ("nan_initializer", "__builtin_nan(\"\")"),
        ] {
            let header = format!("\nstruct Limits\n{{\n    double bound = {value};\n}};\n");
            let error = fail(test, &header);
            assert_error(
                &error,
                ErrorKind::Evaluation,
                line_of(&header, "double bound"),
                &[
                    "field Limits::bound has the value",
                    "which is not a finite number and has no Rust literal",
                ],
            );
        }
    }

    #[test]
    fn generate_writes_finite_floating_point_initializers_as_literals() {
        let text = generate(
            "float_initializers",
            "\nstruct Scales\n{\n    double tiny = 1e-300;\n    float half = 0.5f;\n    double whole = 3;\n};\n",
        );
        assert_contains(&text, "tiny: 1e-300,");
        assert_contains(&text, "half: 0.5,");
        assert_contains(&text, "whole: 3.0,");
    }

    #[test]
    fn generate_emits_an_anonymous_record_nested_in_another_anonymous_record() {
        let header = r"
struct Vec2
{
    union
    {
        struct
        {
            float x;
            float y;
        };
        float v[2];
    };
};
";
        let text = generate("nested_anonymous", header);
        assert_contains(
            &text,
            "pub struct Vec2_anon0_anon0 {
    pub x: f32,
    pub y: f32,
}",
        );
        assert_contains(
            &text,
            "pub union Vec2_anon0 {
    pub anon0: Vec2_anon0_anon0,
    pub v: [f32; 2],
}",
        );
        assert_contains(&text, "pub struct Vec2 {\n    pub anon0: Vec2_anon0,\n}");
        assert_contains(&text, "assert!(size_of::<Vec2>() == 8);");
        assert_contains(
            &text,
            "assert!(::core::mem::offset_of!(Vec2_anon0_anon0, y) == 4);",
        );
    }

    #[test]
    fn generate_refuses_interfaces_when_a_rule_excludes_the_uuid_type() {
        const DECLARATIONS: &[DeclRule] = &[
            DeclRule {
                header: Some("slang.h"),
                pattern: "SlangUUID",
                action: Action::Exclude,
                reason: "a hidden UUID type",
            },
            DeclRule {
                header: None,
                pattern: "*",
                action: Action::Include,
                reason: "a test declaration",
            },
        ];
        const RULES: RuleSet = rules(DECLARATIONS, NO_MACROS);
        let error = fail_rules("uuid_excluded", "", &RULES);
        assert_error(
            &error,
            ErrorKind::Unsupported,
            line_of("", "struct IRoot"),
            &["interface IRoot needs the struct SlangUUID with four fields for its UUID"],
        );
    }

    const SESSION_FLAGS: &str = r"
namespace scope
{
typedef uint32_t SessionFlags;
enum
{
    kSessionFlags_None = 0,
    kSessionFlags_Last = 0x40000000,
};
struct SessionDesc
{
    SessionFlags flags = kSessionFlags_None;
};
}
";

    const SESSION_RULES: RuleSet = RuleSet {
        unnamed_enums: &[UnnamedEnumRule {
            header: "slang.h",
            enumerator: "kSessionFlags_None",
            typedef: "scope::SessionFlags",
            reason: "the session flags",
        }],
        ..DEFAULT_RULES
    };

    #[test]
    fn generate_types_the_constants_of_an_unnamed_enumeration_by_its_typedef() {
        let text = generate_rules("unnamed_assigned", SESSION_FLAGS, &SESSION_RULES);
        assert_contains(&text, "pub type SessionFlags = u32;");
        assert_contains(&text, "pub const kSessionFlags_None: SessionFlags = 0;");
        assert_contains(
            &text,
            "pub const kSessionFlags_Last: SessionFlags = 1_073_741_824;",
        );
        assert_contains(&text, "Self { flags: 0 }");
    }

    #[test]
    fn generate_keeps_unnamed_enumerations_at_the_same_line_of_two_headers() {
        const RULES: RuleSet = RuleSet {
            unnamed_enums: &[
                UnnamedEnumRule {
                    header: "slang.h",
                    enumerator: "kMain_One",
                    typedef: "MainFlags",
                    reason: "the main flags",
                },
                UnnamedEnumRule {
                    header: "slang-extra.h",
                    enumerator: "kExtra_One",
                    typedef: "ExtraFlags",
                    reason: "the extra flags",
                },
            ],
            ..DEFAULT_RULES
        };
        let header = r#"
typedef uint32_t MainFlags;
typedef uint32_t ExtraFlags;
enum
{
    kMain_One = 1,
};
#include "slang-extra.h"
"#;
        let padding = "\n".repeat(usize::try_from(line_of(header, "enum")).expect("fits") - 1);
        let extra = format!("{padding}enum\n{{\n    kExtra_One = 2,\n}};\n");
        let text = generate_with_extra_header(
            "unnamed_same_line",
            header,
            ("slang-extra.h", &extra),
            &RULES,
        );
        assert_contains(&text, "pub const kMain_One: MainFlags = 1;");
        assert_contains(&text, "pub const kExtra_One: ExtraFlags = 2;");
    }

    #[test]
    fn generate_fails_on_an_unnamed_enumeration_that_no_rule_assigns() {
        let error = fail("unnamed_unassigned", SESSION_FLAGS);
        assert_error(
            &error,
            ErrorKind::UnmatchedDeclaration,
            line_of(SESSION_FLAGS, "enum"),
            &["the unnamed enumeration that starts with kSessionFlags_None (slang.h:"],
        );
    }

    #[test]
    fn generate_fails_on_a_value_outside_the_typedef_of_an_unnamed_enumeration() {
        const RULES: RuleSet = RuleSet {
            unnamed_enums: &[UnnamedEnumRule {
                header: "slang.h",
                enumerator: "kNarrow_Big",
                typedef: "NarrowFlags",
                reason: "the narrow flags",
            }],
            ..DEFAULT_RULES
        };
        let header = "\ntypedef uint8_t NarrowFlags;\nenum\n{\n    kNarrow_Big = 256,\n};\n";
        let error = fail_rules("unnamed_too_large", header, &RULES);
        assert_error(
            &error,
            ErrorKind::Evaluation,
            line_of(header, "enum"),
            &["enumerator kNarrow_Big has the value 256, which does not fit the type NarrowFlags"],
        );
    }

    #[test]
    fn generate_fails_on_rules_that_decide_nothing() {
        const DECLARATIONS: &[DeclRule] = &[
            DeclRule {
                header: Some("slang.h"),
                pattern: "Gone*",
                action: Action::Exclude,
                reason: "a removed declaration",
            },
            DeclRule {
                header: None,
                pattern: "*",
                action: Action::Include,
                reason: "a test declaration",
            },
            DeclRule {
                header: None,
                pattern: "IRoot",
                action: Action::Exclude,
                reason: "a shadowed rule",
            },
        ];
        const MACROS: &[MacroRule] = &[
            MacroRule {
                header: None,
                pattern: "OLD_MACRO",
                action: MacroAction::Exclude,
                reason: "a removed macro",
            },
            MacroRule {
                header: None,
                pattern: "*",
                action: MacroAction::Exclude,
                reason: "a test macro",
            },
        ];
        const RULES: RuleSet = RuleSet {
            unnamed_enums: &[UnnamedEnumRule {
                header: "slang.h",
                enumerator: "kGone_None",
                typedef: "GoneFlags",
                reason: "removed flags",
            }],
            ..rules(DECLARATIONS, MACROS)
        };
        let error = fail_rules("stale_rules", "", &RULES);
        assert_eq!(error.kind(), ErrorKind::StaleRule, "{error}");
        assert_eq!(error.location(), None, "{error}");
        for needle in [
            "4 rules of the rule set decide no declaration or macro",
            "the declaration rule Gone* in slang.h (a removed declaration)",
            "the declaration rule IRoot (a shadowed rule)",
            "the macro rule OLD_MACRO (a removed macro)",
            "the unnamed enumeration with the enumerator kGone_None in slang.h to GoneFlags (removed flags)",
        ] {
            assert!(
                error.message().contains(needle),
                "{needle:?} not in: {error}"
            );
        }
        assert!(
            !error.message().contains("a test declaration"),
            "a used rule is reported: {error}"
        );
    }

    #[test]
    fn generate_runs_again_on_this_thread_and_on_another_thread() {
        let _guard = LIBCLANG.lock().unwrap_or_else(PoisonError::into_inner);
        let headers = Headers::new("again", "");
        let first = generate_with(&DEFAULT_RULES, &headers.dir, TARGET)
            .unwrap_or_else(|error| panic!("generation failed: {error}"));
        let second = generate_with(&DEFAULT_RULES, &headers.dir, TARGET)
            .unwrap_or_else(|error| panic!("generation failed: {error}"));
        let dir = headers.dir.clone();
        let third = std::thread::spawn(move || generate_with(&DEFAULT_RULES, &dir, TARGET))
            .join()
            .expect("the thread finishes")
            .unwrap_or_else(|error| panic!("generation failed: {error}"));
        assert_eq!(first, second);
        assert_eq!(first, third);
    }

    #[test]
    fn generate_says_when_this_process_already_holds_libclang() {
        let _guard = LIBCLANG.lock().unwrap_or_else(PoisonError::into_inner);
        let headers = Headers::new("libclang_twice", "");
        let clang = clang::Clang::new().expect("load libclang");
        let error = generate_with(&DEFAULT_RULES, &headers.dir, TARGET)
            .expect_err("a second instance is refused");
        drop(clang);
        assert_eq!(error.kind(), ErrorKind::LibclangInUse);
        assert_eq!(
            error.message(),
            "cannot use libclang, because this process already holds a libclang instance"
        );
    }
}
