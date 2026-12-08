use std::sync::Arc;

use brush_mesh::math::{cross, norm, sub};
use brush_mesh::Mesh;
use brush_render::material::srgb_to_linear;
use brush_render::{
    AmbiencePreset, Camera, GroundKind, RenderMode, RenderSettings, SceneAccel, ToneMapper,
};
use bytemuck::{Pod, Zeroable};
use eframe::egui;
use eframe::egui_wgpu;
use eframe::egui_wgpu::wgpu;
use eframe::egui_wgpu::wgpu::util::DeviceExt;
use eframe::epaint::mutex::RwLock;

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct GpuUniforms {
    pub dims: [u32; 4],       // [width, height, step_samples, frame_seed]
    pub counts: [u32; 4],     // [face_count, bvh_node_count, splat_count, reset_accum]
    pub render_cfg: [u32; 4], // [mode (0=PbrFast,1=PathTrace), max_bounces, ground_kind, tone_mapper]
    pub misc_cfg: [u32; 4],   // [ambience_preset, denoise_enabled, spp_limit, unused]

    pub cam_pos: [f32; 4],   // xyz + fov_scale
    pub cam_right: [f32; 4], // xyz + aspect
    pub cam_up: [f32; 4],    // xyz + aperture
    pub cam_fwd: [f32; 4],   // xyz + focus_dist

    pub sun_dir: [f32; 4],     // xyz + sun_cos_radius
    pub sun_rad: [f32; 4],     // rgb + sky_intensity
    pub sky_horizon: [f32; 4], // rgb + haze
    pub sky_zenith: [f32; 4],  // rgb + stars

    pub ground_col: [f32; 4], // rgb + ground_y
    pub fog_col: [f32; 4],    // rgb + fog_density
    pub fog_misc: [f32; 4],   // [fog_height, fog_falloff, cloud_coverage, key_intensity]

    pub mat_params0: [f32; 4],  // [roughness, metallic, ior, transmission]
    pub mat_params1: [f32; 4],  // [clearcoat, clearcoat_rough, sheen, emission]
    pub mat_weather: [f32; 4],  // [crevice_ao, micro_roughness, wetness, unused]
    pub mat_override: [f32; 4], // [r, g, b, has_override]

    pub post0: [f32; 4], // [exp_scale, bloom_amt, shadows, highlights]
    pub post1: [f32; 4], // [wb_r, wb_g, wb_b, vignette]
    pub post2: [f32; 4], // [contrast, saturation, unused, unused]

    pub splat_lo: [f32; 4], // xyz min bounds
    pub splat_hi: [f32; 4], // xyz max bounds
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct GpuVertex {
    pub pos: [f32; 4],
    pub normal: [f32; 4],
    pub color: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct GpuBvhNode {
    pub lo: [f32; 4],
    pub hi: [f32; 4],
    pub node_meta: [u32; 4], // [start, count, right, 0]
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct GpuSplat {
    pub pos_r: [f32; 4],
    pub norm_o: [f32; 4],
    pub col_d: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
struct PassCfg {
    vals: [u32; 4],
}

#[allow(dead_code)]
struct TargetBuffers {
    width: u32,
    height: u32,
    padded_bytes_per_row: u32,
    accum_buf: wgpu::Buffer,
    albedo_buf: wgpu::Buffer,
    normal_depth_buf: wgpu::Buffer,
    denoise_ping: wgpu::Buffer,
    denoise_pong: wgpu::Buffer,
    bloom_a: wgpu::Buffer,
    bloom_b: wgpu::Buffer,
    out_rgba_buf: wgpu::Buffer,
    out_tex: wgpu::Texture,
    out_egui_view: wgpu::TextureView,
    trace_bg: Option<wgpu::BindGroup>,
    denoise_bgs: [wgpu::BindGroup; 3],
    bloom_extract_bg_accum: wgpu::BindGroup,
    bloom_extract_bg_denoised: wgpu::BindGroup,
    bloom_blur_h_bg: wgpu::BindGroup,
    bloom_blur_v_bg: wgpu::BindGroup,
    post_bg_accum: wgpu::BindGroup,
    post_bg_denoised: wgpu::BindGroup,
}

pub struct GpuRenderer {
    device: wgpu::Device,
    queue: wgpu::Queue,
    egui_renderer: Arc<RwLock<egui_wgpu::Renderer>>,
    texture_id: egui::TextureId,
    adapter_label: String,

    uniform_buf: wgpu::Buffer,
    uniform_bg: wgpu::BindGroup,

    trace_bgl: wgpu::BindGroupLayout,
    denoise_bgl: wgpu::BindGroupLayout,
    bloom_extract_bgl: wgpu::BindGroupLayout,
    bloom_blur_bgl: wgpu::BindGroupLayout,
    post_bgl: wgpu::BindGroupLayout,

    trace_pipe: wgpu::ComputePipeline,
    denoise_pipe: wgpu::ComputePipeline,
    bloom_extract_pipe: wgpu::ComputePipeline,
    bloom_blur_pipe: wgpu::ComputePipeline,
    post_pipe: wgpu::ComputePipeline,

    denoise_cfg_bufs: [wgpu::Buffer; 3],
    bloom_cfg_accum_h: wgpu::Buffer,
    bloom_cfg_denoised_h: wgpu::Buffer,
    bloom_cfg_v: wgpu::Buffer,

    // Scene geometry buffers
    vertex_buf: wgpu::Buffer,
    index_buf: wgpu::Buffer,
    bvh_node_buf: wgpu::Buffer,
    bvh_face_buf: wgpu::Buffer,
    splat_buf: wgpu::Buffer,
    face_count: u32,
    bvh_node_count: u32,
    splat_count: u32,
    splat_lo: [f32; 4],
    splat_hi: [f32; 4],

    targets: TargetBuffers,
    samples: u32,
    frame_seed: u32,
}

impl Drop for GpuRenderer {
    fn drop(&mut self) {
        self.egui_renderer.write().free_texture(&self.texture_id);
    }
}

impl GpuRenderer {
    pub fn new(
        render_state: &egui_wgpu::RenderState,
        init_w: u32,
        init_h: u32,
    ) -> Result<Self, String> {
        let limits = render_state.device.limits();
        if limits.max_storage_buffers_per_shader_stage < 8 {
            return Err(format!(
                "GPU adapter supports only {} storage buffers per stage (need 8)",
                limits.max_storage_buffers_per_shader_stage
            ));
        }

        let device = render_state.device.clone();
        let queue = render_state.queue.clone();
        let info = render_state.adapter.get_info();
        let adapter_label = format!("{} ({:?})", info.name, info.backend);

        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("brush_studio_compute"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shaders.wgsl").into()),
        });

        let uniform_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("uniform_bgl"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::COMPUTE,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });

        let trace_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("trace_bgl"),
            entries: &[
                storage_entry(0, true),  // vertices
                storage_entry(1, true),  // indices
                storage_entry(2, true),  // bvh_nodes
                storage_entry(3, true),  // bvh_faces
                storage_entry(4, true),  // splats
                storage_entry(5, false), // accum_buf
                storage_entry(6, false), // albedo_buf
                storage_entry(7, false), // normal_depth_buf
            ],
        });

        let denoise_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("denoise_bgl"),
            entries: &[
                uniform_entry(8),
                storage_entry(9, true),   // denoise_src
                storage_entry(10, false), // denoise_dst
                storage_entry(11, true),  // d_albedo_buf
                storage_entry(12, true),  // d_normal_depth_buf
            ],
        });

        let bloom_extract_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("bloom_extract_bgl"),
            entries: &[
                uniform_entry(13),
                storage_entry(14, true),  // bloom_full_src
                storage_entry(15, false), // bloom_small_dst
            ],
        });

        let bloom_blur_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("bloom_blur_bgl"),
            entries: &[
                uniform_entry(13),
                storage_entry(16, true),  // bloom_blur_src
                storage_entry(17, false), // bloom_blur_dst
            ],
        });

        let post_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("post_bgl"),
            entries: &[
                uniform_entry(13),
                storage_entry(18, true),  // post_hdr_src
                storage_entry(19, true),  // post_bloom_src
                storage_entry(20, false), // out_rgba_buf
            ],
        });

        let trace_pipe = make_pipeline(&device, "cs_trace", &shader, &[&uniform_bgl, &trace_bgl]);
        let denoise_pipe = make_pipeline(
            &device,
            "cs_denoise",
            &shader,
            &[&uniform_bgl, &denoise_bgl],
        );
        let bloom_extract_pipe = make_pipeline(
            &device,
            "cs_bloom_extract",
            &shader,
            &[&uniform_bgl, &bloom_extract_bgl],
        );
        let bloom_blur_pipe = make_pipeline(
            &device,
            "cs_bloom_blur",
            &shader,
            &[&uniform_bgl, &bloom_blur_bgl],
        );
        let post_pipe = make_pipeline(&device, "cs_post", &shader, &[&uniform_bgl, &post_bgl]);

        let uniform_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("uniform_buf"),
            size: std::mem::size_of::<GpuUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let uniform_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("uniform_bg"),
            layout: &uniform_bgl,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: uniform_buf.as_entire_binding(),
            }],
        });

        let denoise_cfg_bufs = [
            make_pass_cfg(&device, "denoise_cfg_0", [0, 1, 1, 0]),
            make_pass_cfg(&device, "denoise_cfg_1", [1, 2, 0, 0]),
            make_pass_cfg(&device, "denoise_cfg_2", [2, 4, 0, 0]),
        ];
        let bloom_cfg_accum_h = make_pass_cfg(&device, "bloom_cfg_accum_h", [1, 1, 0, 0]);
        let bloom_cfg_denoised_h = make_pass_cfg(&device, "bloom_cfg_denoised_h", [0, 1, 0, 0]);
        let bloom_cfg_v = make_pass_cfg(&device, "bloom_cfg_v", [0, 0, 1, 0]);

        // Initial placeholder geometry buffers (WebGPU requires non-zero buffer sizes)
        let vertex_buf = make_init_storage(&device, "vert_init", &[GpuVertex::zeroed()]);
        let index_buf = make_init_storage(&device, "idx_init", &[0u32; 3]);
        let bvh_node_buf = make_init_storage(&device, "bvh_init", &[GpuBvhNode::zeroed()]);
        let bvh_face_buf = make_init_storage(&device, "bvh_face_init", &[0u32]);
        let splat_buf = make_init_storage(&device, "splat_init", &[GpuSplat::zeroed()]);

        let w = init_w.max(64);
        let h = init_h.max(64);
        let mut targets = allocate_targets(
            &device,
            w,
            h,
            &denoise_bgl,
            &bloom_extract_bgl,
            &bloom_blur_bgl,
            &post_bgl,
            &denoise_cfg_bufs,
            &bloom_cfg_accum_h,
            &bloom_cfg_denoised_h,
            &bloom_cfg_v,
        );
        targets.trace_bg = Some(make_trace_bg(
            &device,
            &trace_bgl,
            &vertex_buf,
            &index_buf,
            &bvh_node_buf,
            &bvh_face_buf,
            &splat_buf,
            &targets,
        ));

        let texture_id = render_state.renderer.write().register_native_texture(
            &device,
            &targets.out_egui_view,
            wgpu::FilterMode::Linear,
        );

        Ok(Self {
            device,
            queue,
            egui_renderer: render_state.renderer.clone(),
            texture_id,
            adapter_label,
            uniform_buf,
            uniform_bg,
            trace_bgl,
            denoise_bgl,
            bloom_extract_bgl,
            bloom_blur_bgl,
            post_bgl,
            trace_pipe,
            denoise_pipe,
            bloom_extract_pipe,
            bloom_blur_pipe,
            post_pipe,
            denoise_cfg_bufs,
            bloom_cfg_accum_h,
            bloom_cfg_denoised_h,
            bloom_cfg_v,
            vertex_buf,
            index_buf,
            bvh_node_buf,
            bvh_face_buf,
            splat_buf,
            face_count: 0,
            bvh_node_count: 0,
            splat_count: 0,
            splat_lo: [0.0; 4],
            splat_hi: [0.0; 4],
            targets,
            samples: 0,
            frame_seed: 1,
        })
    }

    pub fn adapter_label(&self) -> &str {
        &self.adapter_label
    }

    pub fn texture_id(&self) -> egui::TextureId {
        self.texture_id
    }

    pub fn size(&self) -> (u32, u32) {
        (self.targets.width, self.targets.height)
    }

    pub fn samples(&self) -> u32 {
        self.samples
    }

    pub fn reset_accumulation(&mut self) {
        self.samples = 0;
    }

    pub fn upload_scene(&mut self, mesh: &Mesh, accel: &SceneAccel) {
        let normals = &accel.vertex_normals;
        let v_count = mesh.vertex_count();
        let mut verts = Vec::with_capacity(v_count.max(1));
        for i in 0..v_count {
            let p = mesh.vert(i as u32);
            let n = normals.get(i).copied().unwrap_or([0.0, 1.0, 0.0]);
            let c = mesh.color(i as u32);
            let lin = srgb_to_linear(c);
            verts.push(GpuVertex {
                pos: [p[0], p[1], p[2], 1.0],
                normal: [n[0], n[1], n[2], 0.0],
                color: [lin[0], lin[1], lin[2], 1.0],
            });
        }
        if verts.is_empty() {
            verts.push(GpuVertex::zeroed());
        }

        let idxs: Vec<u32> = if mesh.indices.is_empty() {
            vec![0, 0, 0]
        } else {
            mesh.indices.clone()
        };
        self.face_count = mesh.face_count() as u32;

        let bvh_nodes_raw = accel.bvh.nodes();
        let mut nodes = Vec::with_capacity(bvh_nodes_raw.len().max(1));
        for n in bvh_nodes_raw {
            nodes.push(GpuBvhNode {
                lo: [n.lo[0], n.lo[1], n.lo[2], 0.0],
                hi: [n.hi[0], n.hi[1], n.hi[2], 0.0],
                node_meta: [n.start, n.count, n.right, 0],
            });
        }
        self.bvh_node_count = bvh_nodes_raw.len() as u32;
        if nodes.is_empty() {
            nodes.push(GpuBvhNode::zeroed());
        }

        let bvh_faces_raw = accel.bvh.faces();
        let bvh_faces = if bvh_faces_raw.is_empty() {
            vec![0u32]
        } else {
            bvh_faces_raw.to_vec()
        };

        let sp = &mesh.splats;
        let s_count = sp.len();
        self.splat_count = s_count as u32;
        let mut gpu_splats = Vec::with_capacity(s_count.max(1));
        let mut lo = [f32::INFINITY; 3];
        let mut hi = [f32::NEG_INFINITY; 3];
        for i in 0..s_count {
            let p = sp.center(i);
            let n = sp.normal(i);
            let c = sp.color(i);
            let r = (sp.radii[i] * 2.5).max(1e-4);
            let opacity = sp.opacities[i] as f32 / 255.0;
            let lin = srgb_to_linear(c);
            for k in 0..3 {
                lo[k] = lo[k].min(p[k] - r);
                hi[k] = hi[k].max(p[k] + r);
            }
            gpu_splats.push(GpuSplat {
                pos_r: [p[0], p[1], p[2], r],
                norm_o: [n[0], n[1], n[2], opacity],
                col_d: [lin[0], lin[1], lin[2], sp.drips[i]],
            });
        }
        if gpu_splats.is_empty() {
            gpu_splats.push(GpuSplat::zeroed());
            lo = [0.0; 3];
            hi = [0.0; 3];
        }
        self.splat_lo = [lo[0], lo[1], lo[2], 0.0];
        self.splat_hi = [hi[0], hi[1], hi[2], 0.0];

        self.vertex_buf = make_init_storage(&self.device, "vert_buf", &verts);
        self.index_buf = make_init_storage(&self.device, "idx_buf", &idxs);
        self.bvh_node_buf = make_init_storage(&self.device, "bvh_node_buf", &nodes);
        self.bvh_face_buf = make_init_storage(&self.device, "bvh_face_buf", &bvh_faces);
        self.splat_buf = make_init_storage(&self.device, "splat_buf", &gpu_splats);

        self.targets.trace_bg = Some(make_trace_bg(
            &self.device,
            &self.trace_bgl,
            &self.vertex_buf,
            &self.index_buf,
            &self.bvh_node_buf,
            &self.bvh_face_buf,
            &self.splat_buf,
            &self.targets,
        ));
        self.samples = 0;
    }

    pub fn resize(&mut self, width: u32, height: u32) {
        let w = width.max(64);
        let h = height.max(64);
        if self.targets.width == w && self.targets.height == h {
            return;
        }
        let mut next = allocate_targets(
            &self.device,
            w,
            h,
            &self.denoise_bgl,
            &self.bloom_extract_bgl,
            &self.bloom_blur_bgl,
            &self.post_bgl,
            &self.denoise_cfg_bufs,
            &self.bloom_cfg_accum_h,
            &self.bloom_cfg_denoised_h,
            &self.bloom_cfg_v,
        );
        next.trace_bg = Some(make_trace_bg(
            &self.device,
            &self.trace_bgl,
            &self.vertex_buf,
            &self.index_buf,
            &self.bvh_node_buf,
            &self.bvh_face_buf,
            &self.splat_buf,
            &next,
        ));
        self.egui_renderer
            .write()
            .update_egui_texture_from_wgpu_texture(
                &self.device,
                &next.out_egui_view,
                wgpu::FilterMode::Linear,
                self.texture_id,
            );
        self.targets = next;
        self.samples = 0;
    }

    pub fn render_step(
        &mut self,
        cam: &Camera,
        settings: &RenderSettings,
        accel: &SceneAccel,
        step_samples: u32,
        reset: bool,
    ) {
        if reset {
            self.samples = 0;
        }
        let step = if settings.mode == RenderMode::PathTrace {
            let rem = settings.samples.saturating_sub(self.samples);
            if rem == 0 {
                self.reapply_post(cam, settings, accel);
                return;
            }
            step_samples.min(rem).max(1)
        } else {
            1
        };

        self.frame_seed = self.frame_seed.wrapping_add(1);
        let uniforms = build_uniforms(
            self.targets.width,
            self.targets.height,
            step,
            self.frame_seed,
            self.face_count,
            self.bvh_node_count,
            self.splat_count,
            reset || settings.mode != RenderMode::PathTrace,
            self.splat_lo,
            self.splat_hi,
            cam,
            settings,
            accel,
        );
        self.queue
            .write_buffer(&self.uniform_buf, 0, bytemuck::bytes_of(&uniforms));

        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("brush_trace_cmd"),
            });

        let w = self.targets.width;
        let h = self.targets.height;
        let wg_x = w.div_ceil(8);
        let wg_y = h.div_ceil(8);

        if let Some(ref trace_bg) = self.targets.trace_bg {
            let mut cpass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("cs_trace"),
                timestamp_writes: None,
            });
            cpass.set_pipeline(&self.trace_pipe);
            cpass.set_bind_group(0, &self.uniform_bg, &[]);
            cpass.set_bind_group(1, trace_bg, &[]);
            cpass.dispatch_workgroups(wg_x, wg_y, 1);
        }

        let use_denoise = settings.mode == RenderMode::PathTrace && settings.post.denoise;
        self.encode_post_passes(&mut encoder, use_denoise, settings.post.bloom > 0.002);
        self.queue.submit(Some(encoder.finish()));

        if settings.mode == RenderMode::PathTrace {
            self.samples = self.samples.saturating_add(step);
        } else {
            self.samples = 1;
        }
    }

    pub fn reapply_post(&mut self, cam: &Camera, settings: &RenderSettings, accel: &SceneAccel) {
        let uniforms = build_uniforms(
            self.targets.width,
            self.targets.height,
            0,
            self.frame_seed,
            self.face_count,
            self.bvh_node_count,
            self.splat_count,
            false,
            self.splat_lo,
            self.splat_hi,
            cam,
            settings,
            accel,
        );
        self.queue
            .write_buffer(&self.uniform_buf, 0, bytemuck::bytes_of(&uniforms));

        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("brush_post_cmd"),
            });
        let use_denoise = settings.mode == RenderMode::PathTrace && settings.post.denoise;
        self.encode_post_passes(&mut encoder, use_denoise, settings.post.bloom > 0.002);
        self.queue.submit(Some(encoder.finish()));
    }

    fn encode_post_passes(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        use_denoise: bool,
        run_bloom: bool,
    ) {
        let w = self.targets.width;
        let h = self.targets.height;
        let wg_x = w.div_ceil(8);
        let wg_y = h.div_ceil(8);

        if use_denoise {
            for bg in &self.targets.denoise_bgs {
                let mut cpass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                    label: Some("cs_denoise"),
                    timestamp_writes: None,
                });
                cpass.set_pipeline(&self.denoise_pipe);
                cpass.set_bind_group(0, &self.uniform_bg, &[]);
                cpass.set_bind_group(1, bg, &[]);
                cpass.dispatch_workgroups(wg_x, wg_y, 1);
            }
        }

        if run_bloom && w >= 8 && h >= 8 {
            let bw = (w / 4).max(1);
            let bh = (h / 4).max(1);
            let bwg_x = bw.div_ceil(8);
            let bwg_y = bh.div_ceil(8);

            {
                let mut cpass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                    label: Some("cs_bloom_extract"),
                    timestamp_writes: None,
                });
                cpass.set_pipeline(&self.bloom_extract_pipe);
                cpass.set_bind_group(0, &self.uniform_bg, &[]);
                cpass.set_bind_group(
                    1,
                    if use_denoise {
                        &self.targets.bloom_extract_bg_denoised
                    } else {
                        &self.targets.bloom_extract_bg_accum
                    },
                    &[],
                );
                cpass.dispatch_workgroups(bwg_x, bwg_y, 1);
            }

            {
                let mut cpass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                    label: Some("cs_bloom_blur_h"),
                    timestamp_writes: None,
                });
                cpass.set_pipeline(&self.bloom_blur_pipe);
                cpass.set_bind_group(0, &self.uniform_bg, &[]);
                cpass.set_bind_group(1, &self.targets.bloom_blur_h_bg, &[]);
                cpass.dispatch_workgroups(bwg_x, bwg_y, 1);
            }

            {
                let mut cpass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                    label: Some("cs_bloom_blur_v"),
                    timestamp_writes: None,
                });
                cpass.set_pipeline(&self.bloom_blur_pipe);
                cpass.set_bind_group(0, &self.uniform_bg, &[]);
                cpass.set_bind_group(1, &self.targets.bloom_blur_v_bg, &[]);
                cpass.dispatch_workgroups(bwg_x, bwg_y, 1);
            }
        }

        {
            let mut cpass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("cs_post"),
                timestamp_writes: None,
            });
            cpass.set_pipeline(&self.post_pipe);
            cpass.set_bind_group(0, &self.uniform_bg, &[]);
            cpass.set_bind_group(
                1,
                if use_denoise {
                    &self.targets.post_bg_denoised
                } else {
                    &self.targets.post_bg_accum
                },
                &[],
            );
            cpass.dispatch_workgroups(wg_x, wg_y, 1);
        }

        encoder.copy_buffer_to_texture(
            wgpu::TexelCopyBufferInfo {
                buffer: &self.targets.out_rgba_buf,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(self.targets.padded_bytes_per_row),
                    rows_per_image: Some(h),
                },
            },
            wgpu::TexelCopyTextureInfo {
                texture: &self.targets.out_tex,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
        );
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn readback_rgba(&self) -> Option<(u32, u32, Vec<u8>)> {
        let w = self.targets.width;
        let h = self.targets.height;
        let unpadded = w * 4;
        let padded = self.targets.padded_bytes_per_row;
        let buf_size = u64::from(padded) * u64::from(h);
        let read_buf = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("export_readback"),
            size: buf_size,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });

        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("readback_cmd"),
            });
        encoder.copy_buffer_to_buffer(&self.targets.out_rgba_buf, 0, &read_buf, 0, buf_size);
        self.queue.submit(Some(encoder.finish()));

        let slice = read_buf.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |res| {
            let _ = tx.send(res);
        });
        self.device.poll(wgpu::Maintain::Wait);
        if rx.recv().ok()?.is_err() {
            return None;
        }

        let mapped = slice.get_mapped_range();
        let mut rgba = Vec::with_capacity((unpadded * h) as usize);
        for row in 0..h as usize {
            let start = row * padded as usize;
            rgba.extend_from_slice(&mapped[start..start + unpadded as usize]);
        }
        drop(mapped);
        read_buf.unmap();
        Some((w, h, rgba))
    }
}

#[allow(clippy::too_many_arguments)]
pub fn build_uniforms(
    width: u32,
    height: u32,
    step_samples: u32,
    frame_seed: u32,
    face_count: u32,
    bvh_node_count: u32,
    splat_count: u32,
    reset: bool,
    splat_lo: [f32; 4],
    splat_hi: [f32; 4],
    cam: &Camera,
    settings: &RenderSettings,
    accel: &SceneAccel,
) -> GpuUniforms {
    let eye = cam.eye.map(|v| v as f32);
    let target = cam.target.map(|v| v as f32);
    let mut fwd = sub(target, eye);
    let dist = (fwd[0] * fwd[0] + fwd[1] * fwd[1] + fwd[2] * fwd[2])
        .sqrt()
        .max(1e-4);
    fwd = [fwd[0] / dist, fwd[1] / dist, fwd[2] / dist];
    let world_up = if fwd[1].abs() > 0.99 {
        [0.0, 0.0, 1.0]
    } else {
        [0.0, 1.0, 0.0]
    };
    let right = norm(cross(fwd, world_up));
    let up = cross(right, fwd);
    let fov_scale = libm::tanf((cam.fov_deg as f32).clamp(15.0, 120.0).to_radians() * 0.5);
    let aspect = width.max(1) as f32 / height.max(1) as f32;
    let focus_dist = if settings.focus_distance > 0.0 {
        settings.focus_distance
    } else {
        dist
    };

    let amb = &settings.ambience;
    let sun_dir = amb.sun_direction();
    let sun_rad = amb.sun_radiance();
    let sun_cos_radius = libm::cosf(amb.sun_softness_deg.clamp(0.3, 18.0).to_radians() * 0.5);

    let (sky_horizon, sky_zenith, sky_stars, cloud_cov, key_fill) = match amb.preset {
        AmbiencePreset::Studio => ([0.26, 0.27, 0.30], [0.14, 0.15, 0.18], 0.0, 0.0, 1.0),
        AmbiencePreset::Daylight => ([0.64, 0.74, 0.88], [0.16, 0.34, 0.78], 0.0, 0.35, 0.25),
        AmbiencePreset::GoldenHour => ([0.92, 0.60, 0.34], [0.24, 0.34, 0.62], 0.0, 0.30, 0.20),
        AmbiencePreset::Overcast => ([0.64, 0.67, 0.71], [0.46, 0.50, 0.56], 0.0, 0.75, 0.35),
        AmbiencePreset::Dusk => ([0.68, 0.42, 0.46], [0.09, 0.12, 0.28], 0.25, 0.15, 0.15),
        AmbiencePreset::Night => ([0.06, 0.09, 0.16], [0.015, 0.025, 0.06], 1.0, 0.10, 0.20),
    };

    let ground_col = match amb.ground {
        GroundKind::Tiles => [0.58, 0.57, 0.55],
        GroundKind::Concrete => [0.36, 0.35, 0.34],
        GroundKind::StudioSweep => [0.22, 0.23, 0.26],
        GroundKind::ShadowCatcher | GroundKind::None => [0.30, 0.30, 0.32],
    };

    let mode_id = match settings.mode {
        RenderMode::PathTrace => 1,
        RenderMode::Classic | RenderMode::PbrFast => 0,
    };
    let ground_id = match amb.ground {
        GroundKind::None => 0,
        GroundKind::StudioSweep => 1,
        GroundKind::Tiles => 2,
        GroundKind::Concrete => 3,
        GroundKind::ShadowCatcher => 4,
    };
    let tone_id = match settings.post.tone_mapper {
        ToneMapper::AgX => 0,
        ToneMapper::PbrNeutral => 1,
        ToneMapper::Aces => 2,
        ToneMapper::Standard => 3,
    };
    let preset_id = match amb.preset {
        AmbiencePreset::Studio => 0,
        AmbiencePreset::Daylight => 1,
        AmbiencePreset::GoldenHour => 2,
        AmbiencePreset::Overcast => 3,
        AmbiencePreset::Dusk => 4,
        AmbiencePreset::Night => 5,
    };

    let fx = &settings.post;
    let total_ev = (amb.auto_exposure_ev() + fx.exposure_ev).clamp(-10.0, 10.0);
    let exp_scale = libm::powf(2.0, total_ev);
    let wb = white_balance_gain(fx.temperature_k, fx.tint);
    let mat = &settings.material;
    let (ov_rgb, has_ov) = match mat.albedo_override {
        Some(c) => (c, 1.0),
        None => ([0.0; 3], 0.0),
    };

    GpuUniforms {
        dims: [width, height, step_samples, frame_seed],
        counts: [face_count, bvh_node_count, splat_count, u32::from(reset)],
        render_cfg: [
            mode_id,
            settings.max_bounces.clamp(1, 12),
            ground_id,
            tone_id,
        ],
        misc_cfg: [
            preset_id,
            u32::from(fx.denoise),
            settings.samples,
            ((width * 4).div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT)
                * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT)
                / 4,
        ],

        cam_pos: [eye[0], eye[1], eye[2], fov_scale],
        cam_right: [right[0], right[1], right[2], aspect],
        cam_up: [up[0], up[1], up[2], settings.aperture.max(0.0)],
        cam_fwd: [fwd[0], fwd[1], fwd[2], focus_dist],

        sun_dir: [sun_dir[0], sun_dir[1], sun_dir[2], sun_cos_radius],
        sun_rad: [sun_rad[0], sun_rad[1], sun_rad[2], amb.ambient_strength],
        sky_horizon: [sky_horizon[0], sky_horizon[1], sky_horizon[2], amb.sky_haze],
        sky_zenith: [sky_zenith[0], sky_zenith[1], sky_zenith[2], sky_stars],

        ground_col: [
            ground_col[0],
            ground_col[1],
            ground_col[2],
            accel.ground_y(amb),
        ],
        fog_col: [
            sky_horizon[0],
            sky_horizon[1],
            sky_horizon[2],
            amb.fog.density,
        ],
        fog_misc: [
            amb.fog.height,
            amb.fog.falloff.max(0.1),
            cloud_cov,
            key_fill,
        ],

        mat_params0: [
            mat.roughness.clamp(0.02, 1.0),
            mat.metalness.clamp(0.0, 1.0),
            mat.ior.clamp(1.0, 2.5),
            mat.transmission.clamp(0.0, 1.0),
        ],
        mat_params1: [
            mat.clearcoat.clamp(0.0, 1.0),
            mat.clearcoat_roughness.clamp(0.02, 1.0),
            mat.sheen.clamp(0.0, 1.0),
            mat.emission_strength.max(0.0),
        ],
        mat_weather: [
            settings.weathering.crevice_ao.clamp(0.0, 1.0),
            settings.weathering.micro_roughness.clamp(0.0, 1.0),
            settings.weathering.wetness.clamp(0.0, 1.0),
            0.0,
        ],
        mat_override: [ov_rgb[0], ov_rgb[1], ov_rgb[2], has_ov],

        post0: [
            exp_scale,
            fx.bloom.clamp(0.0, 1.0),
            fx.shadows.clamp(0.0, 1.0),
            fx.highlights.clamp(0.0, 1.0),
        ],
        post1: [wb[0], wb[1], wb[2], fx.vignette.clamp(0.0, 1.0)],
        post2: [
            fx.contrast.clamp(-1.0, 1.0),
            fx.saturation.clamp(0.0, 2.0),
            0.0,
            0.0,
        ],

        splat_lo,
        splat_hi,
    }
}

fn kelvin_rgb(temp_k: f32) -> [f32; 3] {
    let t = temp_k.clamp(1500.0, 25000.0) / 100.0;
    let r = if t <= 66.0 {
        255.0
    } else {
        329.69873 * libm::powf(t - 60.0, -0.13320476)
    };
    let g = if t <= 66.0 {
        99.4708 * libm::logf(t) - 161.11957
    } else {
        288.12216 * libm::powf(t - 60.0, -0.07551485)
    };
    let b = if t >= 66.0 {
        255.0
    } else if t <= 19.0 {
        0.0
    } else {
        138.51773 * libm::logf(t - 10.0) - 305.0448
    };
    [
        r.clamp(1.0, 255.0) / 255.0,
        g.clamp(1.0, 255.0) / 255.0,
        b.clamp(1.0, 255.0) / 255.0,
    ]
}

fn white_balance_gain(temp_k: f32, tint: f32) -> [f32; 3] {
    let a = kelvin_rgb(6500.0);
    let b = kelvin_rgb(temp_k);
    let t = tint.clamp(-1.0, 1.0);
    let g = [
        libm::powf(a[0] / b[0], 2.2) * (1.0 + 0.2 * t),
        libm::powf(a[1] / b[1], 2.2) * (1.0 - 0.2 * t),
        libm::powf(a[2] / b[2], 2.2) * (1.0 + 0.2 * t),
    ];
    let luma = (0.2126 * g[0] + 0.7152 * g[1] + 0.0722 * g[2]).max(1e-5);
    [g[0] / luma, g[1] / luma, g[2] / luma]
}

fn storage_entry(binding: u32, read_only: bool) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Storage { read_only },
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    }
}

fn uniform_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform,
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    }
}

fn make_pipeline(
    device: &wgpu::Device,
    entry: &str,
    module: &wgpu::ShaderModule,
    layouts: &[&wgpu::BindGroupLayout],
) -> wgpu::ComputePipeline {
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some(entry),
        bind_group_layouts: layouts,
        push_constant_ranges: &[],
    });
    device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: Some(entry),
        layout: Some(&layout),
        module,
        entry_point: Some(entry),
        compilation_options: Default::default(),
        cache: None,
    })
}

fn make_pass_cfg(device: &wgpu::Device, label: &str, vals: [u32; 4]) -> wgpu::Buffer {
    device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some(label),
        contents: bytemuck::bytes_of(&PassCfg { vals }),
        usage: wgpu::BufferUsages::UNIFORM,
    })
}

fn make_init_storage<T: Pod>(device: &wgpu::Device, label: &str, data: &[T]) -> wgpu::Buffer {
    device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some(label),
        contents: bytemuck::cast_slice(data),
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
    })
}

#[allow(clippy::too_many_arguments)]
fn make_trace_bg(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    vertex_buf: &wgpu::Buffer,
    index_buf: &wgpu::Buffer,
    bvh_node_buf: &wgpu::Buffer,
    bvh_face_buf: &wgpu::Buffer,
    splat_buf: &wgpu::Buffer,
    t: &TargetBuffers,
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("trace_bg"),
        layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: vertex_buf.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: index_buf.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: bvh_node_buf.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 3,
                resource: bvh_face_buf.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 4,
                resource: splat_buf.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 5,
                resource: t.accum_buf.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 6,
                resource: t.albedo_buf.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 7,
                resource: t.normal_depth_buf.as_entire_binding(),
            },
        ],
    })
}

#[allow(clippy::too_many_arguments)]
fn allocate_targets(
    device: &wgpu::Device,
    width: u32,
    height: u32,
    denoise_bgl: &wgpu::BindGroupLayout,
    bloom_extract_bgl: &wgpu::BindGroupLayout,
    bloom_blur_bgl: &wgpu::BindGroupLayout,
    post_bgl: &wgpu::BindGroupLayout,
    denoise_cfg_bufs: &[wgpu::Buffer; 3],
    bloom_cfg_accum_h: &wgpu::Buffer,
    bloom_cfg_denoised_h: &wgpu::Buffer,
    bloom_cfg_v: &wgpu::Buffer,
) -> TargetBuffers {
    let px = u64::from(width) * u64::from(height);
    let vec4_bytes = (px * 16).max(16);
    let bw = u64::from((width / 4).max(1));
    let bh = u64::from((height / 4).max(1));
    let bloom_bytes = (bw * bh * 16).max(16);

    let make_rw = |label: &str, size: u64| {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            size,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        })
    };

    let accum_buf = make_rw("accum_buf", vec4_bytes);
    let albedo_buf = make_rw("albedo_buf", vec4_bytes);
    let normal_depth_buf = make_rw("normal_depth_buf", vec4_bytes);
    let denoise_ping = make_rw("denoise_ping", vec4_bytes);
    let denoise_pong = make_rw("denoise_pong", vec4_bytes);
    let bloom_a = make_rw("bloom_a", bloom_bytes);
    let bloom_b = make_rw("bloom_b", bloom_bytes);

    let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
    let padded_bytes_per_row = (width * 4).div_ceil(align) * align;
    let out_rgba_bytes = (u64::from(padded_bytes_per_row) * u64::from(height)).max(16);
    let out_rgba_buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("out_rgba_buf"),
        size: out_rgba_bytes,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
        mapped_at_creation: false,
    });

    let out_tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("brush_out_tex"),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8UnormSrgb,
        usage: wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::COPY_DST
            | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let out_egui_view = out_tex.create_view(&wgpu::TextureViewDescriptor::default());

    let make_denoise = |label: &str, cfg: &wgpu::Buffer, src: &wgpu::Buffer, dst: &wgpu::Buffer| {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some(label),
            layout: denoise_bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 8,
                    resource: cfg.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 9,
                    resource: src.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 10,
                    resource: dst.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 11,
                    resource: albedo_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 12,
                    resource: normal_depth_buf.as_entire_binding(),
                },
            ],
        })
    };

    let denoise_bgs = [
        make_denoise(
            "denoise_bg_0",
            &denoise_cfg_bufs[0],
            &accum_buf,
            &denoise_ping,
        ),
        make_denoise(
            "denoise_bg_1",
            &denoise_cfg_bufs[1],
            &denoise_ping,
            &denoise_pong,
        ),
        make_denoise(
            "denoise_bg_2",
            &denoise_cfg_bufs[2],
            &denoise_pong,
            &denoise_ping,
        ),
    ];

    let make_extract = |label: &str, cfg: &wgpu::Buffer, src: &wgpu::Buffer| {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some(label),
            layout: bloom_extract_bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 13,
                    resource: cfg.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 14,
                    resource: src.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 15,
                    resource: bloom_a.as_entire_binding(),
                },
            ],
        })
    };
    let bloom_extract_bg_accum = make_extract("bloom_ext_accum", bloom_cfg_accum_h, &accum_buf);
    let bloom_extract_bg_denoised =
        make_extract("bloom_ext_denoised", bloom_cfg_denoised_h, &denoise_ping);

    let make_blur = |label: &str, cfg: &wgpu::Buffer, src: &wgpu::Buffer, dst: &wgpu::Buffer| {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some(label),
            layout: bloom_blur_bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 13,
                    resource: cfg.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 16,
                    resource: src.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 17,
                    resource: dst.as_entire_binding(),
                },
            ],
        })
    };
    let bloom_blur_h_bg = make_blur("bloom_blur_h", bloom_cfg_accum_h, &bloom_a, &bloom_b);
    let bloom_blur_v_bg = make_blur("bloom_blur_v", bloom_cfg_v, &bloom_b, &bloom_a);

    let make_post = |label: &str, cfg: &wgpu::Buffer, src: &wgpu::Buffer| {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some(label),
            layout: post_bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 13,
                    resource: cfg.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 18,
                    resource: src.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 19,
                    resource: bloom_a.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 20,
                    resource: out_rgba_buf.as_entire_binding(),
                },
            ],
        })
    };
    let post_bg_accum = make_post("post_accum", bloom_cfg_accum_h, &accum_buf);
    let post_bg_denoised = make_post("post_denoised", bloom_cfg_denoised_h, &denoise_ping);

    TargetBuffers {
        width,
        height,
        padded_bytes_per_row,
        accum_buf,
        albedo_buf,
        normal_depth_buf,
        denoise_ping,
        denoise_pong,
        bloom_a,
        bloom_b,
        out_rgba_buf,
        out_tex,
        out_egui_view,
        trace_bg: None,
        denoise_bgs,
        bloom_extract_bg_accum,
        bloom_extract_bg_denoised,
        bloom_blur_h_bg,
        bloom_blur_v_bg,
        post_bg_accum,
        post_bg_denoised,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gpu_struct_layouts_are_std430_aligned() {
        assert_eq!(std::mem::size_of::<GpuUniforms>() % 16, 0);
        assert_eq!(std::mem::size_of::<GpuVertex>(), 48);
        assert_eq!(std::mem::size_of::<GpuBvhNode>(), 48);
        assert_eq!(std::mem::size_of::<GpuSplat>(), 48);
        assert_eq!(std::mem::size_of::<PassCfg>(), 16);
    }

    #[test]
    fn wgsl_contains_all_compute_entrypoints() {
        let src = include_str!("shaders.wgsl");
        for ep in [
            "fn cs_trace",
            "fn cs_denoise",
            "fn cs_bloom_extract",
            "fn cs_bloom_blur",
            "fn cs_post",
        ] {
            assert!(src.contains(ep), "missing WGSL entry point {ep}");
        }
    }
}
