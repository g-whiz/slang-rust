# Upstream Reports

| Field | Value |
| --- | --- |
| Status | Living document |
| Date | 2026-12-28 |
| Applies to | Every defect of an upstream project that this repository records and that should be reported to that project, and every request to an upstream project that the owner decided to make |

## 1. Introduction

This document is the one to-do list of the bug reports that the project should make to upstream projects. An upstream project is a project whose code the crates build on, such as Slang, and a report is an issue in that project's public tracker. The list treats WARP, the software adapter of Direct3D 12 from Microsoft, and the NVIDIA driver as upstream projects as well, although the crates only run on them.

The list exists so that a defect that should be reported is not lost between the change that records it and the owner's decision to report it. Section 2 states the rules for an entry, Section 3 lists the entries, and Sections 4 to 9 hold the drafts written so far.

## 2. Rules for Entries

An agent that records a defect of an upstream project that should be reported adds its entry to Section 3 in the same change, as Hard Rule 14 of `AGENTS.md` requires. An agent that cannot tell whether a defect should be reported adds the entry with the status "Owner to decide" and says why in one sentence, so that the owner decides instead of the agent.

An entry cites the record of the defect by its identifier and does not repeat its input, outcome, or source location, because a second copy diverges from the first (Hard Rule 1 of `AGENTS.md`).

The record of a defect is its row in the list of known upstream bugs for its project, which is Section 3.12 of `docs/design/slang-compiler.md` for Slang and Section 3.1 of `docs/design/slang-rhi.md` for slang-rhi. For naga, which is part of the wgpu repository, it is the item in Section 3.5 of `docs/design/slango.md`. For WARP and the NVIDIA driver, it is the row in Section 3.1.1 of `docs/design/slang-rhi.md`.

The identifiers in Section 3 are the identifiers of those records. A request to an upstream project that is not a defect, such as a request to update a submodule, also gets an entry when the owner decided to make it, with an identifier of the form `REQ-<n>` and the section of the design document that states its facts as its record.

A draft is the one exception, because an issue has to state the facts itself. A draft states what the row and the API documentation of the affected call record as observed, and flags anything that it reconstructs in a note for the owner. A change to the row updates the draft in the same change.

An entry holds the identifier, the upstream project, a one-line title that can serve as the title of the issue, and the status. When its draft is written, the draft is a section of its own in this document, and the status names that section.

Nothing in this document is posted without the owner's explicit go-ahead in the current session, because a report speaks for the project in a public repository (Hard Rule 14 of `AGENTS.md`). When a report is posted, the status of its entry and the column "Report" of its row both record the address of the issue, and the section of its draft is removed, because the issue then holds its text.

An entry stays in the list after its report is posted. The entry and its row are removed when the recorded Slang no longer has the defect. For WARP, the WARP of the hosted Windows runner decides, and for the NVIDIA driver, the driver of the development container. The identifier is never reused.

## 3. Entries

Each identifier is a record that Section 2 names for the entry's upstream project, or a request of Section 2, and the column "Upstream project" names the project's repository on GitHub, or the vendor for WARP and the NVIDIA driver.

| Identifier | Upstream project | Title | Status |
| --- | --- | --- | --- |
| KB-1 | Slang, `shader-slang/slang` | A C++ exception escapes `findAndCheckEntryPoint` and `getLayout` for a type nested past the limit of 128 levels | Reported, <https://github.com/shader-slang/slang/issues/14448> |
| KB-2 | Slang, `shader-slang/slang` | Reflection functions let a C++ exception escape when a length comes from a generic value parameter | Draft not written. It has the same kind of cause as KB-1, so the owner may prefer to add it to issue 14448 instead of a new issue |
| KB-3 | Slang, `shader-slang/slang` | `spReflection_FindTypeByName` crashes the process for some malformed or deeply nested type names | Draft not written |
| KB-5 | Slang, `shader-slang/slang` | A static Slang without `slang-glslang` reports the missing library only in the diagnostics of a successful generation of SPIR-V | Owner to decide. The row records this as a behaviour of Slang rather than a defect, so it may not be worth an issue. Draft not written |
| KB-6 | Slang, `shader-slang/slang` | `spReflectionType_GetElementCount` returns 0 instead of `SLANG_UNBOUNDED_SIZE` for an array without a length | Draft not written |
| KB-7 | Slang, `shader-slang/slang` | `spReflection_getGlobalConstantBufferBinding` returns 0 on SPIR-V when the global constant buffer is at another binding | Draft written in Section 4, not posted |
| KB-9 | Slang, `shader-slang/slang` | `bwd_diff` gives a wrong derivative without a diagnostic for a function that leaves a `while` loop early by `return` or `break` | Reported, <https://github.com/shader-slang/slang/issues/15380> |
| KB-10 | Slang, `shader-slang/slang` | `bwd_diff` of a function with a `no_diff coopVecMatMul` fails with an internal compiler error for SPIR-V | Draft not written |
| KB-11 | Slang, `shader-slang/slang` | The backward pass of a `slang.neural` layer fails to compile to host-callable code with "unexpected IR opcode during code emit" | Draft not written. The input has to be reduced to one layer before a report |
| KB-12 | Slang, `shader-slang/slang` | The cooperative vector accumulate functions are not atomic on a target that lowers them to loops | Draft not written. The defect is reproduced on CUDA |
| KB-13 | Slang, `shader-slang/slang` | Native cooperative vectors for OptiX do not compile through NVRTC with the headers of OptiX 9.0 | Owner to decide. The headers of NVIDIA turn the feature off under NVRTC, so the cause may lie outside Slang, and it was seen only with the capability forced. Draft not written |
| KB-14 | Slang, `shader-slang/slang` | `coopVecMatMul` with a matrix in a `StructuredBuffer` or an `RWStructuredBuffer` fails for the targets `ptx` and `cuda` with an internal error of IR validation, E40007 | Draft not written. The defect is reproduced with `slangc` 2026.23.1, and the row holds the smallest input |
| KB-15 | Slang, `shader-slang/slang` | On CUDA, and for some types on the CPU, reflection gives the pointee of a pointer another size and alignment, and its fields other offsets, than the generated code uses | Draft not written. The row holds the inputs and the cause |
| KB-16 | Slang, `shader-slang/slang` | An array of arrays of a resource, or an array of a resource inside an array of structures, gives invalid SPIR-V | Reported, <https://github.com/shader-slang/slang/issues/15056>. Others opened the issue, and the project added a comment, <https://github.com/shader-slang/slang/issues/15056#issuecomment-8014601166> |
| KB-17 | Slang, `shader-slang/slang` | `spReflectionTypeLayout_findFieldIndexByName` crashes for every name in a structure that inherits | Reported, <https://github.com/shader-slang/slang/issues/15379> |
| KB-18 | Slang, `shader-slang/slang` | `bwd_diff` of a loop with `&&` and a flag in its condition crashes the compiler | Draft not written |
| KB-19 | Slang, `shader-slang/slang` | `bwd_diff` of a `while` loop with a `return` and a `continue` crashes the compiler | Draft not written |
| KB-20 | Slang, `shader-slang/slang` | `bwd_diff` of a `while (true)` loop with a `return` inside fails with the internal compiler error E99997, "Unhandled control flow inst" | Draft not written |
| KB-21 | Slang, `shader-slang/slang` | A generic entry point specialized with a type of an imported module that is not composed fails with "The key already exists in Dictionary", and `getLayout` aborts, when that module declares a global parameter | Draft not written. The row holds the smallest input |
| KB-22 | Slang, `shader-slang/slang` | After a load that failed on a missing import, `loadModuleFromSource` returns success for the same text and refuses the corrected text | Draft not written |
| KB-23 | Slang, `shader-slang/slang` | Reflection gives the element of a `StructuredBuffer` of an interface without `[anyValueSize]` another size than the SPIR-V uses | Draft not written |
| KB-24 | Slang, `shader-slang/slang` | An exported link-time type that names itself as its value overflows the stack | Draft not written. The failing call has to be found before a report |
| KB-25 | Slang, `shader-slang/slang` | An exported link-time type whose value is its own interface crashes the process | Draft not written. The failing call has to be found before a report |
| KB-26 | Slang, `shader-slang/slang` | `getEntryPointCode` corrupts the heap after a failed `getEntryPointMetadata` of a fragment entry point that uses a `type_param` without an argument | Draft not written. The row holds the input |
| KB-28 | Slang, `shader-slang/slang` | `createTypeConformanceComponentType` crashes the process when the type is the interface itself | Draft not written. The row holds the input |
| KB-29 | Slang, `shader-slang/slang` | A C++ exception escapes `IComponentType::specialize` for a generic type without its arguments | Draft not written. The defect was seen through `slango` only, so it has to be reproduced with Slang alone before a report |
| KB-30 | Slang, `shader-slang/slang` | A global `type_param` specialized with an interface crashes the process | Draft not written. The crash was seen once in a trial run outside the test suite, no output was saved, and that Slang causes it is inferred, so it has to be reproduced with Slang alone before a report |
| KB-31 | Slang, `shader-slang/slang` | An `extern static const int` takes the value of an `export static const float` without a diagnostic | Draft not written. The defect was seen through `slango` only, so it has to be reproduced with Slang alone before a report |
| KB-41 | Slang, `shader-slang/slang` | Reflection ignores the data layout that a structured buffer names, so its offsets differ from those of the generated SPIR-V | Draft not written |
| KB-42 | Slang, `shader-slang/slang` | Reflection ignores the attribute `[[vk::offset(...)]]` of a field | Draft not written |
| KB-43 | Slang, `shader-slang/slang` | `spReflection_GetTypeLayout` reads a null pointer for a type that is or names an `extern` type or a global type parameter, and also crashes for an array whose length is an `extern` constant | Draft not written. Whether the array has the same cause is not known. Loading a module in `slango` can reach the crash too, through a descriptor handle whose target names such a type |
| KB-44 | Slang, `shader-slang/slang` | Loading a module overflows the stack for a generic structure that inherits from a structure with a field of that generic | Draft not written. The defect was observed once |
| KB-45 | Slang, `shader-slang/slang` | `spReflectionTypeLayout_getBindingRangeImageFormat` crashes for a layout that is itself a texture or an array of textures | Draft not written |
| KB-51 | Slang, `shader-slang/slang` | The SPIR-V of a ray tracing program with a callable entry point whose global parameters are only `ParameterBlock`s leaves descriptor set 0 empty, so the set number of each block is one too high | Draft not written. The defect is reproduced on Vulkan through slang-rhi and `slango`, and its cause is a reading of the source that no patch confirmed |
| KB-61 | Slang, `shader-slang/slang` | `RAY_FLAG_FORCE_OMM_2_STATE` gives invalid SPIR-V, because Slang declares no capability for opacity micromaps | Draft not written. The input has to be reduced before a report |
| KB-62 | Slang, `shader-slang/slang` | On OptiX, `TraceRay` passes 16 payload values for a payload of 9 to 15 values and 32 for one of 17 to 31, so a pipeline configured for the exact size fails | Draft not written. The failure is reproduced on OptiX. Its cause, and the access past the end of the payload array, were read in the source |
| KB-63 | Slang, `shader-slang/slang` | `usesBindlessResourceHeap` returns `false` for code for the CPU and CUDA that converts a `DescriptorHandle` to its resource with `bit_cast` | Draft not written. The result is reproduced for the CPU, C++, and CUDA targets, and its cause was read in the source |
| KB-64 | Slang, `shader-slang/slang` | `bit_cast<uint2>` of a `DescriptorHandle` fails for HLSL with "unexpected IR opcode during code emit" | Draft not written. The plan is to propose a fix upstream after the branch `feature/bindless` is merged, and the owner reviews it |
| KB-65 | Slang, `shader-slang/slang` | A structure with a `DescriptorHandle` to a buffer of itself fails for HLSL with "circularity during codegen". For CPU and CUDA targets, a C++ exception escapes from `IComponentType::getLayout` and ends the process | Owner to decide. The choice is between a new issue and a comment on <https://github.com/shader-slang/slang/issues/13396>, which is open for the same failure with pointers. Draft not written |
| KB-66 | Slang, `shader-slang/slang` | Reflection gives a field of several types of the core module, such as `CoopVec`, `DifferentialPair`, and `NativeString`, the size 0, while the generated C++ and CUDA code gives it a size, so the shader reads the later fields from other offsets. For a `CoopVec` in the elements of a buffer, the reflected stride is too small as well. The crates refuse these types in parameters on these devices (RHI-110 of `docs/design/slang-rhi.md`) | Owner to decide. Slang may not mean some of these types, such as `NativeString`, for the parameters or buffers of a shader, and may then not treat the mismatch as a defect. Whether it means `CoopVec` and `DifferentialPair` for these uses was not checked. Draft not written |
| KB-67 | Slang, `shader-slang/slang` | Code generation for SPIR-V ends the process with a segmentation fault for an entry point with a `DifferentialPair` as a `uniform` parameter of its own | Draft not written. The cause is not known, and no existing issue was found |
| KB-68 | Slang, `shader-slang/slang` | Reflection gives an `Optional` of an `Optional` one flag, while the generated code has two, so the later fields are at other offsets in the code | Fixed upstream by the pull request <https://github.com/shader-slang/slang/pull/15199>, which Slang 2026.24.2 has, so no report is needed |
| KB-69 | Slang, `shader-slang/slang` | Reflection gives an `Optional<T>` a flag when `T` is a link-time type, a type parameter, or a `Conditional` that stands for a pointer, while the generated code has none | Draft not written. The row holds the inputs and the cause |
| KB-70 | Slang, `shader-slang/slang` | On CUDA, reflection gives a vector of 4 `BFloat16`, or of 2 or 4 `FloatE4M3` or `FloatE5M2`, the alignment of the whole vector, while the generated code aligns it like one number | Draft not written. The row holds the input and the cause |
| KB-71 | Slang, `shader-slang/slang` | On CUDA, a matrix stored by columns among the `uniform` parameters of a compute entry point is read transposed, and most shapes that are not square have another size or alignment than reflection gives | Draft not written. The row holds the input and the cause |
| KB-72 | Slang, `shader-slang/slang` | An any-hit entry point with a parameter `inout CoopVec<float, 4>` crashes the compiler | Draft not written. The failing call and the target have to be found before a report |
| KB-73 | Slang, `shader-slang/slang` | `getLayout` ends the process for the array `float x[2][N]` when nothing defines the `extern static const int N` | Draft not written |
| KB-74 | Slang, `shader-slang/slang` | `spReflectionTypeLayout_findFieldIndexByName` crashes for every name in a `Tuple`, or in an `Optional` that Slang lays out as one | Draft not written. It fails at the same place as KB-17, so the owner may prefer a comment on <https://github.com/shader-slang/slang/issues/15379> |
| KB-75 | Slang, `shader-slang/slang` | `spReflectionType_GetRowCount` and `spReflectionType_GetColumnCount` end the process when a link-time constant gives the count of a matrix | Draft not written. By a reading, it has the same cause as KB-2, so one report may cover both |
| KB-76 | Slang, `shader-slang/slang` | On CUDA and the CPU, reflection gives the descriptor handle of an append or consume buffer in a `StructuredBuffer` too few bytes, and on the CPU also that of a `Buffer<T>` or an `RWBuffer<T>` | Draft not written. A kernel has to show the wrong offset before a report |
| KB-77 | Slang, `shader-slang/slang` | On CUDA and the CPU, a structure that leads to itself through a pointer gets two layouts behind a pointer, and a type that holds the structure while its layout is unfinished counts it as empty | Draft not written. The row holds the inputs and the cause. Slang 2026.24.2 has the defect too |
| KB-78 | Slang, `shader-slang/slang` | On CUDA and the CPU, reflection gives an `OutputVertices`, an `OutputIndices`, or an `OutputPrimitives` in a `uniform` parameter or a `ConstantBuffer` the size 0, while the generated code stores it as an array | Draft not written. Slang 2026.24.2 has to be checked before a report |
| NKB-1 | wgpu, `gfx-rs/wgpu` | A compute shader from Slang's SPIR-V with a `continue` in a `for` loop passes naga and never finishes | Draft not written. The SPIR-V has to be reduced before a report. The fault appears to lie in naga, but its cause was not traced in the source of naga |
| NKB-2 | wgpu, `gfx-rs/wgpu` | naga rejects Slang's SPIR-V of a backward derivative with a loop with "Expression can't be introduced - it's already in scope" | Owner to decide. The fault may lie in naga or in the SPIR-V of Slang, so the SPIR-V has to be checked with `spirv-val` and reduced before a report. Draft not written |
| NKB-3 | wgpu, `gfx-rs/wgpu` | naga ignores the stride of an array in a uniform buffer when it writes Metal code, so a shader reads wrong values | Draft not written. The smallest input of the record has to be run on Metal before a report, because the defect was observed in a larger kernel and its cause was read in the source |
| NKB-4 | wgpu, `gfx-rs/wgpu` | The HLSL writer of naga, and before naga 31 its MSL writer, fails on a loop whose `continuing` block uses the result of an atomic operation of the body | Fix proposed in the draft pull request <https://github.com/gfx-rs/wgpu/pull/11561> (Section 9.3). Its cause is that of NKB-6, and the same fix covers both. The draft of a separate report is in Section 7, not posted |
| NKB-5 | wgpu, `gfx-rs/wgpu` | naga writes the strong compare-exchange of SPIR-V as `atomic_compare_exchange_weak_explicit` in Metal code, which can fail spuriously | Draft written in Section 8, not posted. The defect was read in the source and not observed |
| NKB-6 | wgpu, `gfx-rs/wgpu` | The HLSL writer of naga, and before naga 31 its MSL writer, computes a wrong value for a loop whose `continuing` block stores a value that depends on something else that the loop changes | Fix proposed in the draft pull request <https://github.com/gfx-rs/wgpu/pull/11561> (Section 9.3). The draft of a comment is in Section 9.2, not posted. It belongs to issue <https://github.com/gfx-rs/wgpu/issues/4558>, which describes the fault and which pull request 10459 fixed for MSL only |
| NKB-7 | wgpu, `gfx-rs/wgpu` | The SPIR-V reader of naga panics for a texel load from a 2D array texture with constant coordinates | Draft not written. The defect is reproduced with naga 30.0.2, and its cause was read in the source. A report needs the SPIR-V of the input and a run with the latest naga |
| NKB-8 | wgpu, `gfx-rs/wgpu` | naga rejects Slang's SPIR-V of `GetDimensions` on a 2D array texture with "Index 2 is out of bounds for expression" | Owner to decide. The fault may lie in naga or in the SPIR-V of Slang, so the SPIR-V has to be checked with `spirv-val` before a report. Draft not written |
| RKB-1 | slang-rhi, `shader-slang/slang-rhi` | The range check of `readBuffer` can overflow, so a range past the end of a buffer passes it | Draft not written. The defect was read in the source and is not reproduced yet |
| RKB-2 | slang-rhi, `shader-slang/slang-rhi` | On D3D12, `createShaderProgram`, `createComputePipeline`, or `createRenderPipeline` fails for a program with a `ConstantBuffer` and a global uniform. By a calculation that was not run, a kernel with two or more constant buffers and a global uniform can instead read the values of the wrong constant buffer without an error | Draft not written. The report has to lead with the wrong values, which first have to be run on D3D12. The row records their input and the one cause of all three outcomes: the root signature counts the buffer of the globals twice in a register. The report can cite the captured message of D3D12 about overlapping registers, which the row quotes. For the failure of a pipeline, the failing `HRESULT` and the message of the D3D12 debug layer are not captured. One report covers both kinds of pipeline, which share the root signature of the program |
| RKB-3 | slang-rhi, `shader-slang/slang-rhi` | An exhausted GPU descriptor heap on D3D12 leaves an empty chunk in the arena of a command buffer, whose reset then aborts the process in an assertion | Draft not written. The defect was read in the source and is not reproduced yet |
| RKB-4 | slang-rhi, `shader-slang/slang-rhi` | `readBuffer` on D3D12 ignores `offset` for a buffer in `ReadBack` memory | Owner to decide. The defect was read in the source and is not reproduced, and the crate `slang-rhi` cannot reach it, because its `MemoryType` has no counterpart of the native `ReadBack`, so the owner decides whether it is worth an issue |
| RKB-5 | slang-rhi, `shader-slang/slang-rhi` | On Vulkan, an array of `ConstantBuffer` parameters is bound as if it had one element | Draft not written. The defect is reproduced on Vulkan, and the row records the message of the Khronos validation layer |
| RKB-7 | slang-rhi, `shader-slang/slang-rhi` | `getFormatSupport` on D3D12 reports the support of the shader resource format, so `D32Float` lacks `DepthStencil` | Draft not written. The defect was read in the source and is not reproduced yet |
| RKB-8 | slang-rhi, `shader-slang/slang-rhi` | `getFormatSupport` on Vulkan takes `CopySource` and `CopyDestination` from the features of linear tiling, while textures use optimal tiling | Draft not written. The defect was read in the source and is not reproduced yet |
| RKB-9 | slang-rhi, `shader-slang/slang-rhi` | The Vulkan backend always enables depth clamping, which needs the feature `depthClamp`, and ignores `depthClipEnable`, so a primitive outside the depth range is clamped on Vulkan and clipped on D3D12 | Draft not written. The difference between the backends is observed on Vulkan and D3D12, and the missing check of the feature was read in the source |
| RKB-10 | slang-rhi, `shader-slang/slang-rhi` | On Vulkan, `translateShaderStage` maps the hull stage to the tessellation evaluation stage and the domain stage to the tessellation control stage | Draft not written. The defect is reproduced on Vulkan, and the row records the message of the Khronos validation layer. RKB-10 to RKB-12 together keep tessellation from working in slang-rhi, so the owner may prefer one issue for all three |
| RKB-11 | slang-rhi, `shader-slang/slang-rhi` | On Vulkan, a render pipeline never gets `pTessellationState`, and `RenderPipelineDesc` has no field for the number of control points of a patch | Draft not written. The defect is reproduced on Vulkan, and the row records the message of the Khronos validation layer |
| RKB-12 | slang-rhi, `shader-slang/slang-rhi` | On D3D12, `translatePrimitiveTopology` has no case for `PatchList` and returns `D3D_PRIMITIVE_TOPOLOGY_UNDEFINED` | Draft not written. The defect was read in the source and is not reproduced yet |
| RKB-14 | slang-rhi, `shader-slang/slang-rhi` | On Vulkan, the barrier before a build covers its scratch buffer only for the shader stages, so two builds that share a scratch buffer are not ordered, in one command buffer or in consecutive submissions | Draft not written. The defect is reproduced on Vulkan, and the row records the message of the Khronos validation layer |
| RKB-15 | slang-rhi, `shader-slang/slang-rhi` | On CUDA and the CPU, a compute entry point named `main` is not found, because Slang renames it to `main_0` and slang-rhi looks it up by its original name | Draft not written. The defect is reproduced on CUDA and on the CPU, and the source location on the CPU was read |
| RKB-17 | slang-rhi, `shader-slang/slang-rhi` | The CPU backend reports every field of `DeviceLimits` as 0 except the largest counts of thread groups of a dispatch | Owner to decide. The CPU backend may report 0 on purpose for limits that a host does not have, which the source does not say, so the owner decides whether it is a defect worth an issue |
| RKB-18 | slang-rhi, `shader-slang/slang-rhi` | On Vulkan, the barriers around `convertCooperativeVectorMatrix` name the shader stages, so they do not order the conversion | Draft not written. The defect was read in the source and is not reproduced yet. It has the same kind of cause as RKB-14, so one issue may cover both |
| RKB-19 | slang-rhi, `shader-slang/slang-rhi` | On Vulkan, `globalBarrier` makes earlier writes visible to later reads only, so a write after a write is not ordered | Draft not written. The defect was read in the source and is not reproduced yet |
| RKB-20 | slang-rhi, `shader-slang/slang-rhi` | On Vulkan, two consecutive `uploadBufferData` calls into overlapping ranges of one buffer are not ordered | Draft written in Section 5, not posted |
| RKB-21 | slang-rhi, `shader-slang/slang-rhi` | On the CPU and CUDA, a `ConstantBuffer` inside an array of structures is bound without the stride of the structure, which crashes the process | Draft not written. The defect is reproduced on the CPU and CUDA, and its cause was read in the source |
| RKB-22 | slang-rhi, `shader-slang/slang-rhi` | On OptiX, `buildAccelerationStructure` ignores the source of an update, so an update into another structure works on whatever that structure holds | Draft not written. The defect is reproduced on OptiX, and its cause was read in the source |
| RKB-23 | slang-rhi, `shader-slang/slang-rhi` | On OptiX, `copyAccelerationStructure` with the mode `Clone` falls through to a compaction | Draft not written. The defect is reproduced on OptiX, and its cause was read in the source |
| RKB-25 | slang-rhi, `shader-slang/slang-rhi` | On Vulkan, two builds of one command encoder into the same acceleration structure are not ordered | Draft not written. The defect is reproduced on Vulkan, and the row records the message of the Khronos validation layer. It has the same cause as RKB-20, so one issue may cover both |
| RKB-26 | slang-rhi, `shader-slang/slang-rhi` | Binding a pipeline whose program has an array of resources without a length or with a link-time length, or on the CPU an array of `DescriptorHandle` with a link-time length, aborts the process | Draft not written. The defect is reproduced on Vulkan and on the CPU, for the handles on the CPU only. Its cause was read in the source for the arrays of resources |
| RKB-110 | slang-rhi, `shader-slang/slang-rhi` | A change of the state of one layer of a texture also changes every later layer of the same mip levels | Draft not written. The defect was read in the source and is not reproduced yet |
| RKB-111 | slang-rhi, `shader-slang/slang-rhi` | On Vulkan, `createSampler` ignores `mipLODBias` | Draft not written. The defect was read in the source and is not reproduced yet |
| RKB-112 | slang-rhi, `shader-slang/slang-rhi` | On Vulkan, a render target view of one face of a cube texture gets the view type of a cube | Draft not written. The defect was read in the source and is not reproduced yet. Before a draft, the rule of Vulkan on the count of layers of a cube view has to be read (RHA-34 of `docs/design/slang-rhi.md`) |
| RKB-113 | slang-rhi, `shader-slang/slang-rhi` | On CUDA, a read-write view of a texture ignores its range of layers | Draft not written. The defect was read in the source and is not reproduced yet |
| RKB-114 | slang-rhi, `shader-slang/slang-rhi` | On CUDA, `createTexture` ignores the usage `UnorderedAccess` and creates every array without the flag for surface access | Draft not written. The missing flag was read in the source, and the one write that a probe tried gave no wrong result (Section 11.10.1 of `docs/design/slang-rhi.md`) |
| RKB-115 | slang-rhi, `shader-slang/slang-rhi` | On Vulkan, `createTexture` ignores the result of the upload of the initial data | Draft not written. The defect was read in the source and is not reproduced yet |
| RKB-116 | slang-rhi, `shader-slang/slang-rhi` | On Vulkan, `createSampler` limits `maxLod` to 1000 but not `minLod`, so a sampler with a `minLOD` above 1000 is invalid | Draft not written. The defect is reproduced on Vulkan, and the row records the message of the Khronos validation layer |
| RKB-117 | slang-rhi, `shader-slang/slang-rhi` | On CUDA, a texture with several mip levels and no sampler in its description gives the first level for every level that a shader asks for | Fix proposed in the draft pull request <https://github.com/shader-slang/slang-rhi/pull/1055> |
| RKB-118 | slang-rhi, `shader-slang/slang-rhi` | On CUDA, binding a view of some mip levels of a cube aborts the process in an assertion | Fix proposed in the draft pull request <https://github.com/shader-slang/slang-rhi/pull/1056> |
| RKB-119 | slang-rhi, `shader-slang/slang-rhi` | On CUDA, the texture object of a texture of integers gets a linear filter, which CUDA allows only for textures that return floating-point data | Draft not written. The defect is reproduced on CUDA on one GPU, and its cause was read in the source |
| RKB-120 | slang-rhi, `shader-slang/slang-rhi` | On Vulkan, `getDescriptorHandle` of an acceleration structure returns a descriptor index, while Slang by default takes the handle as a device address | Owner to decide. The interface may be meant for a shader that declares a descriptor heap of its own, so the owner decides whether the mismatch is worth an issue. A probe showed the side of Slang in the generated SPIR-V. The side of slang-rhi was read in the source, and no ray was traced. Draft not written |
| RKB-121 | slang-rhi, `shader-slang/slang-rhi` | On Vulkan, the set layout of the bindless descriptors is created without `vkGetDescriptorSetLayoutSupport`, although its default counts exceed the guaranteed minimum of `maxPerSetDescriptors` | Draft not written. The defect was read in the source and is not reproduced yet |
| RKB-123 | slang-rhi, `shader-slang/slang-rhi` | On Vulkan, slang-rhi binds each `ParameterBlock` one descriptor set too high when the program also has push constants and nothing else in set 0 | Reported, <https://github.com/shader-slang/slang/issues/12349>, in the repository of Slang, for a storage image in the block. The draft pull request <https://github.com/shader-slang/slang-rhi/pull/810> is not merged |
| RKB-125 | slang-rhi, `shader-slang/slang-rhi` | On Vulkan, a callable, miss, or closest hit entry point with a `uniform` parameter of its own aborts the process in an assertion | Draft not written. The defect is reproduced on Vulkan, and its cause is a reading of the source. The source line of the heap corruption in one variant is not known |
| RKB-129 | slang-rhi, `shader-slang/slang-rhi` | On CUDA, `createTexture` creates every array without the flag for texture gather, which `tex2Dgather` needs | Draft not written. The defect was read in the source and is not reproduced yet |
| RKB-130 | slang-rhi, `shader-slang/slang-rhi` | On Vulkan, a submission waits for its fences at `VK_PIPELINE_STAGE_BOTTOM_OF_PIPE_BIT`, so its commands are not ordered after the wait | Draft not written. Synchronization validation reports the hazard in an equivalent plain Vulkan program, and no command was observed to run early |
| RKB-131 | slang-rhi, `shader-slang/slang-rhi` | On CUDA, `submit` sets the values of its signal fences before the GPU has finished the work | Owner to decide. The defect was read in the source and is not reproduced, and the crate `slang-rhi` cannot reach it, because it creates no fence on CUDA, so the owner decides whether it is worth an issue. Draft not written |
| RKB-132 | slang-rhi, `shader-slang/slang-rhi` | On D3D12, `waitForFences` can report success early after a wait that timed out, and a long finite timeout wraps in the cast to 32-bit milliseconds | Draft not written. The defect was read in the source and is not reproduced yet |
| RKB-133 | slang-rhi, `shader-slang/slang-rhi` | On Vulkan, `drawIndirect` with a count buffer passes the offset of the arguments as the offset of the count | Owner to decide. The defect was read in the source and is not reproduced, and the crate `slang-rhi` cannot reach it, because it passes no count buffer, so the owner decides whether it is worth an issue. Draft not written |
| RKB-134 | slang-rhi, `shader-slang/slang-rhi` | On Vulkan, no barrier makes a copy into a buffer in `ReadBack` memory visible to the host before the host reads it | Draft not written. The defect was deduced from the source and the Vulkan specification and never observed |
| RKB-135 | slang-rhi, `shader-slang/slang-rhi` | On the CPU, `waitForFences` with a finite timeout above a limit between 230 and 240 years times out for a value that is already reached | Draft not written. The defect is reproduced on the CPU, and its cause was read in the source |
| RKB-136 | slang-rhi, `shader-slang/slang-rhi` | On Vulkan, debug groups and markers call the functions of `VK_EXT_debug_utils` although the extension is off | Owner to decide. The crash was observed only under the API dump layer, and the crate `slang-rhi` cannot reach the defect, because it makes no such call without the extension, so the owner decides whether it is worth an issue. Draft not written |
| RKB-137 | slang-rhi, `shader-slang/slang-rhi` | On Vulkan, `TimestampQuery` is reported without a check of `timestampValidBits` of the queue family | Draft not written. The defect was read in the source and is not reproduced yet |
| RKB-138 | slang-rhi, `shader-slang/slang-rhi` | On D3D12, a query of work that never finished counts as resolved after the device is removed | Draft not written. The defect was read in the source and is not reproduced yet |
| RKB-139 | slang-rhi, `shader-slang/slang-rhi` | On Vulkan, two render passes into the same target one after the other have no barrier between them | Draft not written. The Khronos validation layer reports the hazard with a setting that is off by default, the cause was read in the source, and no wrong pixel was observed |
| RKB-140 | slang-rhi, `shader-slang/slang-rhi` | On Vulkan, a build of spheres with an index buffer uses the count of vertices as the count of primitives | Draft not written. The defect was read in the source and is not reproduced yet |
| RKB-141 | slang-rhi, `shader-slang/slang-rhi` | On OptiX, every ray misses a structure of linear swept spheres that was built with `PreferFastBuild` | Draft not written. The defect is reproduced on OptiX, and its cause is a reading of the source that no patch confirmed. The `main` of slang-rhi at `8f58663` of 2026-12-21 still has that code, and no issue or pull request that covers the defect was found. Before a draft names the cause, the rule that the flags must match has to be read on its page of the OptiX programming guide |
| RKB-175 | slang-rhi, `shader-slang/slang-rhi` | On the CPU, binding a pipeline whose program has a `ConstantBuffer` with contents of an unknown size aborts the process in an assertion | Draft not written. The row holds the input and the cause. It ends in the same assertion as RKB-26, so one issue may cover both |
| WKB-1 | WARP, Microsoft | WARP crashes when one thread releases a compute pipeline state while another thread's first dispatch of a pipeline is compiled | Owner to decide, with low priority, because the crates need no fix and the defect was observed on one version of WARP only. Draft written in Section 6, not posted. The source of the reproduction is the local file `.code-review/warp-crash/two-device-d3d12.cpp` of the main checkout, which git ignores |
| WKB-2 | WARP, Microsoft | On WARP, rays miss some or all of the geometry of an acceleration structure after an update into another structure or an update of a copy | Draft not written. The defect is reproduced through slang-rhi only, so a plain D3D12 program that shows it would strengthen a report. The report can also cover the error that the D3D12 debug layer prints for an update into a structure of the compacted size, which contradicts the DXR specification |
| WKB-3 | NVIDIA driver, NVIDIA | The driver crashes in `vkCreateDevice` on a card that the environment variable `CUDA_VISIBLE_DEVICES` hides from CUDA | Owner to decide, because the crash was observed with one version of the driver on one GPU only, and the extension or feature that triggers it is not known. Draft not written |
| REQ-1 | Slang, `shader-slang/slang` | Update the submodule `external/metal-cpp` to the metal-cpp for macOS 15.2 that slang-rhi pins, so that slang-rhi builds its Metal backend from the Slang tree | Draft not written. Its record is Section 7.4 of `docs/design/slang-rhi-sys.md` |
| REQ-2 | slang-rhi, `shader-slang/slang-rhi` | Report the limits of ray tracing in `DeviceLimits`: the maximum recursion depth, the maximum count of rays in one dispatch, the alignment of a scratch buffer, and the maximum sizes of a ray payload and of hit attributes | Draft not written. Its record is Section 3 of `docs/design/slang-rhi.md`, and RHI-38 and RHI-40 of that design state what the crate does without the limits |
| REQ-3 | slang-rhi, `shader-slang/slang-rhi` | Report the properties of cooperative vectors on Vulkan: the largest number of components, the shader stages, and the component types that accumulate for training | Owner to decide, because a request needs the owner's decision and the crates work without the properties. Its record is Section 3.3 of `docs/design/slang-rhi.md`. Draft not written |
| REQ-44 | slang-rhi, `shader-slang/slang-rhi` | Report the largest subdivision level of an opacity micromap that the device takes, for the 2-state and for the 4-state format | Owner to decide, because a request needs the owner's decision. Its record is Section 11.13.1 of `docs/design/slang-rhi.md`, and RHI-104 of that design states which levels the safe path refuses without the limit. Draft not written |
| REQ-45 | Slang, `shader-slang/slang` | Emit `RAYQUERY_FLAG_ALLOW_OPACITY_MICROMAPS` as the second template argument of `RayQuery` in HLSL | Owner to decide, because a request needs the owner's decision. Its record is Section 11.13.1 of `docs/design/slang-rhi.md`, and RHI-100 of that design states what the crate leaves out on D3D12 without the flag. Draft not written |

The status of an entry is one of these values:

- Draft not written: The defect should be reported or the request made, and no draft exists yet.
- Draft written: The draft is in a section of this document and is not posted.
- Fix proposed: A pull request that fixes the defect is open in the upstream project, and the status gives its address.
- Owner to decide: The agent that added the entry could not tell whether the defect should be reported.
- Reported: The issue is posted, and the status gives its address.

## 4. Draft Report for KB-7

Section 4.1 lists what the owner checks before posting, and is not part of the issue. Sections 4.2 to 4.8 are the text of the issue, in its order, and each of their headings becomes a heading of the issue.

### 4.1. Checks Before Posting

The row of KB-7 records the declarations of the shader, the target, that the entry point `main` reads `k`, and the outcome on x86_64 Linux. The rest of the draft is a reconstruction:

- The attributes, the parameters, and the body of `main` in Section 4.4.
- The steps in Section 4.5.
- The C++ names in Sections 4.5 and 4.7, which translate the Rust names in the row.
- The version in Section 4.3, which is that of the recorded Slang, because the row names only the dynamic route.

Before posting, the owner or an agent with the owner's go-ahead checks that Sections 4.4 and 4.5 reproduce the outcome of Section 4.7 with the recorded Slang. The repository records no `slangc` command line that reproduces the defect, so the draft names none.

### 4.2. Title

`spReflection_getGlobalConstantBufferBinding` returns 0 on SPIR-V when the global constant buffer is at another binding

### 4.3. Version and Platform

The Slang version is `2026.23.1`, the Slang of the Vulkan SDK 1.4.370.0, used as the shared library of that SDK. The platform is x86_64 Linux. The record names no other platform.

### 4.4. Shader

This module declares two buffers at bindings 0 and 1 and one global uniform, which Slang places in the global constant buffer:

```slang
[[vk::binding(0)]] RWStructuredBuffer<float> data : register(u0);
[[vk::binding(1)]] RWStructuredBuffer<float> more : register(u1);
uniform float k;

[shader("compute")]
[numthreads(1, 1, 1)]
void main(uint3 id : SV_DispatchThreadID)
{
    data[id.x] = k;
}
```

### 4.5. Steps to Reproduce

1. Create a global session, and a session with one target whose format is `SLANG_SPIRV`.
2. Load the module of Section 4.4 from source, find the entry point `main`, compose the module and the entry point, and link the composite.
3. Call `getLayout(0)` on the linked program, and then `getGlobalConstantBufferBinding()` on the returned `slang::ProgramLayout`, which calls `spReflection_getGlobalConstantBufferBinding`.
4. Generate the SPIR-V of the entry point with `getEntryPointCode(0, 0)` and disassemble it.

### 4.6. Expected Result

`getGlobalConstantBufferBinding()` returns 2, the binding that the generated SPIR-V gives the global constant buffer.

### 4.7. Observed Result

`getGlobalConstantBufferBinding()` returns 0, while the generated SPIR-V contains `OpDecorate %globalParams Binding 2`.

The one public call observed to give 2 is `getOffset(SLANG_PARAMETER_CATEGORY_DESCRIPTOR_TABLE_SLOT)` on the variable layout that `getGlobalParamsVarLayout()` returns.

For a program without global uniform data, `getGlobalConstantBufferBinding()` also returns 0, and so does that offset. A caller therefore cannot tell a global constant buffer at binding 0 from no global constant buffer by either value. Only the kind of the type layout of the global parameters, which is `slang::TypeReflection::Kind::ConstantBuffer` when the buffer exists, shows whether there is one.

### 4.8. Suspected Cause

`spReflection_getGlobalConstantBufferBinding` looks for the resource kind `ConstantBuffer` and returns 0 when it finds none, in `source/slang/slang-reflection-api.cpp`, lines 5544 to 5553. For a Vulkan target, the allocation of the binding records the kind `DescriptorTableSlot` instead, in `source/slang/layout-and-binding/slang-parameter-binding.cpp`, lines 3271 to 3292. The line numbers are those of the commit `2cce5d213`.

## 5. Draft Report for RKB-20

Section 5.1 lists what the owner checks before posting, and is not part of the issue. Sections 5.2 to 5.7 are the text of the issue, in its order, and each of their headings becomes a heading of the issue.

### 5.1. Checks Before Posting

The row of RKB-20 records two overlapping uploads through `CommandEncoder::upload_buffer` of `slang-rhi`, the message of the validation layer, and the source location. The steps in Section 5.4 are a reconstruction in C++ names, and their sizes and offsets are examples.

Before posting, the owner or an agent with the owner's go-ahead checks that Section 5.4 reproduces the outcome of Section 5.6 with the recorded slang-rhi.

### 5.2. Title

On Vulkan, two consecutive `uploadBufferData` calls into overlapping ranges of one buffer are not ordered

### 5.3. Version and Platform

The slang-rhi is the submodule `external/slang-rhi` of Slang `v2026.23.1`, commit `2cce5d213`. The platform is x86_64 Linux with the Vulkan backend, on an NVIDIA adapter and on lavapipe.

### 5.4. Steps to Reproduce

1. Enable the Khronos validation layer with synchronization validation.
2. Create a buffer of 16 bytes in `MemoryType::DeviceLocal` memory with the usage `BufferUsage::CopyDestination`.
3. In one `ICommandEncoder`, call `uploadBufferData` with 16 bytes at the offset 0, and then with 8 other bytes at the offset 4. Record no other use of the buffer between the two calls.
4. Finish the encoder, submit the command buffer, and wait for the queue.

### 5.5. Expected Result

The second upload runs after the first, so the overlap holds the bytes of the second, and the layer reports no hazard.

### 5.6. Observed Result

The layer reports `SYNC-HAZARD-WRITE-AFTER-WRITE` for `vkCmdCopyBuffer` on both adapters. The buffer held the expected bytes on both, so no wrong result was observed.

### 5.7. Suspected Cause

`StateTracking::setBufferState` adds a barrier only when the state of the buffer changes or the new state is `UnorderedAccess`, in `src/state-tracking.h`, line 53. Both copies require the state `CopyDestination`, so the second one gets no barrier. The line number is that of the slang-rhi of Section 5.3.

## 6. Draft Report for WKB-1

Section 6.1 lists what the owner checks before posting, and is not part of the report. Sections 6.2 to 6.7 are the text of the report, in its order, and each of their headings becomes a heading of the report.

### 6.1. Checks Before Posting

The row of WKB-1 records the input, the counts of crashes, and the faulting functions. The entry of WKB-1 in Section 3 names the local file that holds the source of the program. The repository holds neither that source, nor its two kernels, nor a dump of a crash.

Before posting, the owner or an agent with the owner's go-ahead does the following:

1. Compile the two kernels, which the program loads from `out/first.dxil` and `out/second.dxil`, and check that the program reproduces the outcome of Section 6.6. The variable `TWO_DEVICE_VARIANT` set to `distinct` gives each thread its own kernel, and without it both threads use the first.
2. Attach the source, the kernels, and a dump.
3. Check whether the current version of WARP still has the defect.
4. Choose where to post, because this repository records no public tracker of WARP.

### 6.2. Title

WARP crashes when one thread releases a compute pipeline state while another thread's first dispatch of a pipeline is compiled

### 6.3. Version and Platform

The `d3d10warp.dll` is version 10.0.26100.33648, on a Windows runner that GitHub hosts. Another version of WARP, a hardware adapter, and the D3D12 debug layer were not tested.

### 6.4. Steps to Reproduce

The attached C++ source, 168 lines, performs steps 2 and 3.

1. Compile two different one-line compute kernels for the profile `cs_6_6` ahead of time.
2. Start two threads. Each thread opens a device on the WARP adapter and creates its own command queue and fence.
3. In each thread, repeat these steps 8 times, with one of the two kernels for each thread:
    1. Create a compute pipeline state from the kernel with `CreateComputePipelineState`.
    2. Record `Dispatch(1, 1, 1)` with it, and submit the command list with `ExecuteCommandLists`.
    3. Signal the fence and wait for it.
    4. Release the pipeline state.
4. Run the program several hundred times.

### 6.5. Expected Result

Every process ends normally, because D3D12 devices and pipeline states are free-threaded, and each thread releases a pipeline state only after its own work with it has finished.

### 6.6. Observed Result

The process ends with the access violation 0xc0000005 in 440 of 806 runs. When both threads use the same kernel, it does so in 24 of 4131 runs.

Every dump of a crash faults in `d3d10warp!JITBaseVariable::OptimizeCopy` or at `d3d10warp!PixelJitProgram::ClassifyVars+0x223`. The faulting thread is in `ID3D12CommandQueue::ExecuteCommandLists` or is a thread of WARP's pool, while another thread is in the final `Release` of an `ID3D12PipelineState`.

No process crashed in thousands of runs with any one of these changes:

- One lock around each repetition of step 3.
- Pipeline states kept until the thread ends.
- One pipeline state for each thread, created once.

### 6.7. Suspected Cause

The stacks suggest, but do not prove, that WARP's cleanup of a deleted shader races with the compilation of a shader on another thread.

## 7. Draft Report for NKB-4

Section 7.1 lists what the owner checks before posting, and is not part of the issue. Sections 7.2 to 7.7 are the text of the issue, in its order, and each of their headings becomes a heading of the issue.

### 7.1. Checks Before Posting

The record of NKB-4 holds the kernel, the outcomes, and the source locations. Section 7.4 describes a scratch program that the repository does not hold, and the HLSL in Section 7.6 is an excerpt of its output.

Before posting, the owner or an agent with the owner's go-ahead does the following:

1. Check that Section 7.4 reproduces the HLSL of Section 7.6 with the current naga. On 2026-12-23, naga 31.0.1 wrote the same faulty assignment for this kernel, and its MSL assigned the result of the atomic operation, which was read and not run.
2. Attach the SPIR-V that step 1 of Section 7.4 writes, so that a reader needs no Slang.
3. Decide whether a separate report is still needed, because the pull request of Section 9.3 covers this defect as well. The owner can name this input in its description instead.

### 7.2. Title

The HLSL writer of naga fails on a loop whose `continuing` block uses the result of an atomic operation of the body

### 7.3. Version and Platform

The naga is version 30.0.2, and version 30.0.1 has the same code. In version 31.0.1, the HLSL writer still fails, and the MSL writer, which pull request 10459 changed, writes the kernel correctly. The kernel below fails with the writers of naga alone, on x86_64 Linux. A larger kernel with a compare-exchange loop of the same shape fails through wgpu 30.0.1, on D3D12 with WARP and on Metal. The SPIR-V comes from Slang `v2026.23.1`.

### 7.4. Steps to Reproduce

1. Save this Slang kernel as `k.slang`, and compile it with `slangc k.slang -target spirv -o k.spv`. With `-O0`, the value goes through a variable and the failure does not occur.

   ```slang
   RWStructuredBuffer<uint> r;
   [shader("compute")]
   [numthreads(1, 1, 1)]
   void k()
   {
       uint old = 0;
       for (;;)
       {
           uint seen;
           InterlockedAdd(r[0], old, seen);
           if (seen > 9) break;
           old = seen;
       }
   }
   ```

2. Read the SPIR-V with `naga::front::spv`, and validate the module.
3. Write the module with `naga::back::hlsl` for shader model 6.0, with the default options otherwise. For the failure of the MSL writer of 30.0.1, write it with `naga::back::msl` for version 2.4.

### 7.5. Expected Result

The writer produces valid code, as `naga::back::wgsl` does for the same module.

### 7.6. Observed Result

The validator accepts the module. The HLSL writer returns without an error, but one assignment has no right-hand side, and DXC refuses the code with "expected expression":

```hlsl
if (!loop_init) {
    phi_17_ = ;
}
loop_init = false;
uint _e6 = phi_17_;
uint _e9; r.InterlockedAdd(int(0)*4+0, _e6, _e9);
```

The MSL writer of 30.0.1 panics at `src/back/msl/writer.rs`, line 3031, with "internal error: entered unreachable code".

Through wgpu, the creation of the compute pipeline fails with "DXC compile error" on D3D12, and the process gets the same panic on Metal.

### 7.7. Suspected Cause

The SPIR-V reader stores the next value of the phi in the `continuing` block of the loop. In 30.0.1, both writers print that block at the start of the loop, behind a flag, and so before the body: `src/back/hlsl/writer.rs`, lines 2610 to 2625, and `src/back/msl/writer.rs`, lines 4100 to 4114.

An `AtomicResult` expression gets its name only when its statement in the body is written. In the `continuing` block it has none yet, so the HLSL writer prints nothing for it (lines 4649 to 4654), and the MSL writer reaches `unreachable!()`. The line numbers are those of naga 30.0.1.

## 8. Draft Report for NKB-5

Section 8.1 lists what the owner checks before posting, and is not part of the issue. Sections 8.2 to 8.6 are the text of the issue, in its order, and each of their headings becomes a heading of the issue.

### 8.1. Checks Before Posting

The defect was read in the source of naga. No run showed a lost addition, and Section 8.5 says so.

Before posting, the owner or an agent with the owner's go-ahead does the following:

1. Check the statement on spurious failures in Section 8.5 against the Metal Shading Language Specification, which this repository does not cite.
2. Search the tracker for an existing issue.
3. Decide whether to try a reproduction on Metal first.

### 8.2. Title

naga writes the strong compare-exchange of SPIR-V as `atomic_compare_exchange_weak_explicit` in Metal code, which can fail spuriously

### 8.3. Version and Platform

The naga is version 30.0.2, and version 30.0.1 has the same code. The platform is Metal. The SPIR-V comes from Slang `v2026.23.1`.

### 8.4. Expected Result

`OpAtomicCompareExchange` of SPIR-V fails only when the stored value differs from the comparator. A shader can therefore take a returned value that equals the comparator as success, as the loop of this Slang kernel does. `slangc square.slang -target spirv -o square.spv` compiles it:

```slang
StructuredBuffer<float> x;
RWStructuredBuffer<uint> gradient;

void accumulate(uint i, float value)
{
    for (;;)
    {
        uint old, seen;
        InterlockedAdd(gradient[i], 0, old);
        InterlockedCompareExchange(gradient[i], old, asuint(asfloat(old) + value), seen);
        if (seen == old) break;
    }
}

[shader("compute")]
[numthreads(64, 1, 1)]
void square() { accumulate(0, 2.0 * x[0]); }
```

The Metal code should keep that guarantee, for example by calling the weak function again when it fails although the values are equal.

### 8.5. Observed Result

This was found by reading the source, and no wrong result was observed. For the kernel above, the MSL writer calls the weak function once in each round of the loop, through this helper:

```metal
bool swapped = metal::atomic_compare_exchange_weak_explicit(
    atomic_ptr, &cmp, v,
    metal::memory_order_relaxed, metal::memory_order_relaxed
);
return _atomic_compare_exchange_result_Uint_4_{cmp, swapped};
```

Metal allows the weak function to fail although the values are equal. The returned value then equals the comparator, so the loop would end and its addition would be lost.

### 8.6. Suspected Cause

The SPIR-V reader gives `OpAtomicCompareExchange` the result type `AtomicCompareExchangeWeakResult`, in `src/front/spv/next_block.rs`, line 3005, and SPIR-V code reads only the value of that result. The MSL writer implements the operation with one call of `atomic_compare_exchange_weak_explicit`, in `src/back/msl/writer.rs`, line 4900. The line numbers are those of naga 30.0.1.

## 9. Draft Comment for NKB-6

This draft is a comment on issue 4558 of `gfx-rs/wgpu`, "Mistranslation of `loop` with `continuing` block", which dates from 2023. Pull request 10459, merged on 2026-10-27, says that it fixes the issue partially. It changed the MSL writer, and a comment of that day by its author says that the issue still tracks the HLSL and GLSL writers.

Section 9.1 lists what the owner checks before posting, and is not part of the comment. Section 9.2 is the text of the comment. Section 9.3 describes the fix, which is open as a draft pull request.

### 9.1. Checks Before Posting

The record of NKB-6 holds the kernel, the outcomes, and the source locations. On 2026-12-23, the steps in Section 9.2 gave the stated HLSL and MSL with naga 30.0.1. With naga 31.0.1, the HLSL was the same, and the MSL was right. The record also states how the 113 loops of the last paragraph were tested.

The owner first decides whether the comment is still needed beside the pull request of Section 9.3. Before posting, the owner or an agent with the owner's go-ahead does the following:

1. Read the issue and pull request 10459 again, and check that the issue is still open, that no later change fixes the HLSL writer, and that no comment already reports the same input.
2. Check that the steps in Section 9.2 reproduce the outcome with the current naga.
3. Attach the SPIR-V and the HLSL that naga writes for it, so that a reader needs no Slang.

### 9.2. Text of the Comment

The HLSL writer still has this fault in naga 31.0.1, after #10459 fixed the MSL writer. It gives wrong results, without an error, for simple loops in SPIR-V from the Slang compiler. This kernel should write the sum of `a[0]` to `a[3]`. The HLSL that naga writes for it computes the sum of `a[1]` to `a[4]`:

```slang
StructuredBuffer<float> a;
RWStructuredBuffer<float> r;

[shader("compute")]
[numthreads(1, 1, 1)]
void main()
{
    float s = 0;
    for (int j = 0; j < 4; ++j) s += a[j];
    r[0] = s;
}
```

To reproduce it, compile the kernel with `slangc sum.slang -target spirv -o sum.spv` from Slang `v2026.23.1`, read the SPIR-V with `naga::front::spv`, and write it with `naga::back::hlsl`. The HLSL holds this at the start of the loop, where `phi_16_` is `j` and `phi_20_` is `s`:

```hlsl
if (!loop_init) {
    phi_16_ = asint(asuint(phi_16_) + asuint(int(1)));
    phi_20_ = (phi_20_ + asfloat(a.Load(phi_16_*4+0)));
}
```

Slang turns `s` and `j` into `OpPhi` instructions. The SPIR-V reader stores their next values in the `continuing` block, which is correct (`src/front/spv/function.rs`, lines 204 to 298 in 30.0.1).

The HLSL writer prints that block at the start of the loop, before the body (`src/back/hlsl/writer.rs`, lines 2834 to 2879 in 31.0.1, and lines 2588 to 2633 in 30.0.1). The values that the body computes have no name there yet, so the writer prints their expressions again. The shader then evaluates them after an earlier store of the same block, and here it reads `a[j]` with the next `j`.

The same happens when the body writes memory after it reads it, such as an element of a buffer or a `groupshared` variable: the expression printed again reads the new contents.

We saw the wrong values at run time through wgpu 30.0.1 on D3D12 with WARP, in a larger kernel with such a sum. We also ran 113 small loops through the HLSL of naga and DXC to SPIR-V on Vulkan. With 30.0.1 and with 31.0.1, the same 26 of them gave wrong values, and DXC refused the HLSL of three more, whose `continuing` block uses the result of an atomic operation. The MSL of 31.0.1 was right for all 106 loops that we compiled for the CPU, with a stand-in for the Metal library.

### 9.3. The Fix

On 2026-12-23, the owner decided to fix NKB-6 in naga (Section 4.12 of `docs/design/slango.md`). The fix is open as the draft pull request <https://github.com/gfx-rs/wgpu/pull/11561>, which holds three commits. It covers the HLSL and GLSL writers, the part of issue 4558 that pull request 10459 left open, and it also fixes NKB-4, which has the same cause. Another contributor described an equivalent change in a comment on that issue.

The rules of wgpu ask that the person who submits a change understands it, writes the description by hand, and states the use of AI. The owner therefore edits the description and marks the pull request ready for review. No agent does either or comments on the pull request. Sections 7 and 9.2 hold facts for the description, not its text.
