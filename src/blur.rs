//! Camera motion blur without a prepass.
//!
//! Bevy's motion blur needs a depth + motion vector prepass: the whole scene drawn a second
//! time (~1.2 ms on the outdoor maps) to know how every pixel moved. In this simulator nothing
//! on screen moves but the camera (the drone you fly is the camera), so a pixel's motion follows
//! from its depth, which the main pass already wrote, and the camera's last two poses: rebuild
//! the point in view space, project it with last frame's camera, and blur along the difference.
//! Same look (shutter angle, samples, the noise between them), a fraction of the cost.

use bevy::core_pipeline::{schedule::Core3d, Core3dSystems, FullscreenShader};
use bevy::prelude::*;
use bevy::render::{
    diagnostic::RecordDiagnostics,
    render_resource::{
        binding_types::{sampler, texture_2d, texture_depth_2d, texture_depth_2d_multisampled, uniform_buffer},
        BindGroupEntries, BindGroupLayoutDescriptor, BindGroupLayoutEntries, CachedRenderPipelineId, ColorTargetState, ColorWrites, FragmentState,
        LoadOp, Operations, PipelineCache, RenderPassColorAttachment, RenderPassDescriptor, RenderPipelineDescriptor, Sampler, SamplerBindingType,
        SamplerDescriptor, ShaderStages, ShaderType, StoreOp, TextureFormat, TextureSampleType, UniformBuffer,
    },
    renderer::{RenderContext, RenderDevice, RenderQueue, ViewQuery},
    sync_world::RenderEntity,
    view::{Msaa, ViewDepthStencilTexture, ViewTarget},
    Extract, ExtractSchedule, Render, RenderApp, RenderStartup, RenderSystems,
};
use std::collections::HashMap;

/// On a camera: blur with the camera's motion during the shutter (`shutter` = fraction of the
/// frame time it's open), `samples` taps either side.
#[derive(Component, Clone, Copy, Debug, PartialEq)]
pub struct CameraBlur {
    pub shutter: f32,
    pub samples: u32,
}

/// Last frame's camera (world_from_view, clip_from_view), and the reprojection for this frame.
#[derive(Component, Default)]
struct BlurPrev {
    prev: Option<(bevy::math::Affine3A, Mat4)>,
    reproj: Mat4,
    view_from_clip: Mat4,
}

#[derive(Clone, Copy, ShaderType)]
struct BlurUniform {
    /// Last frame's clip_from_view times this frame's view_from... (view space now -> clip then)
    reproj: Mat4,
    view_from_clip: Mat4,
    /// x = shutter, y = samples, z = frame, w = longest blur (fraction of the picture)
    params: Vec4,
}

#[derive(Component)]
struct ExtractedBlur(BlurUniform);

#[derive(Component)]
struct BlurBuffer(UniformBuffer<BlurUniform>);

pub struct BlurPlugin;

impl Plugin for BlurPlugin {
    fn build(&self, app: &mut App) {
        bevy::asset::embedded_asset!(app, "shaders/blur.wesl");
        app.add_systems(
            PostUpdate,
            (attach, track).chain().after(bevy::camera::CameraUpdateSystems).after(bevy::transform::TransformSystems::Propagate),
        );
        let Some(render_app) = app.get_sub_app_mut(RenderApp) else { return };
        render_app
            .add_systems(RenderStartup, init_pipeline)
            .add_systems(ExtractSchedule, extract)
            .add_systems(Render, prepare.in_set(RenderSystems::PrepareResources))
            .add_systems(Core3d, draw.in_set(Core3dSystems::PostProcess).before(bevy::core_pipeline::tonemapping::tonemapping));
    }
}

fn attach(mut commands: Commands, mut cams: Query<(Entity, &mut Camera3d), (With<CameraBlur>, Without<BlurPrev>)>, gone: Query<Entity, (With<BlurPrev>, Without<CameraBlur>)>) {
    for (e, mut c) in &mut cams {
        commands.entity(e).insert(BlurPrev::default());
        // the pass reads the depth buffer
        c.depth_texture_usages.0 |= bevy::render::render_resource::TextureUsages::TEXTURE_BINDING.bits();
    }
    for e in &gone {
        commands.entity(e).remove::<BlurPrev>();
    }
}

/// This frame's reprojection: view space now -> last frame's clip space.
fn track(time: Res<Time>, mut cams: Query<(&GlobalTransform, &Camera, &mut BlurPrev)>) {
    let paused = time.delta_secs() <= 0.0;
    for (gt, cam, mut b) in &mut cams {
        let now = gt.affine();
        let clip = cam.clip_from_view();
        // a teleport (reset, new map) or a paused game: no streak
        let (prev, prev_clip) = match b.prev {
            Some((p, c)) if !paused && p.translation.distance(now.translation) < 200.0 => (p, c),
            _ => (now, clip),
        };
        // (relative pose first: both poses are kilometres from the origin)
        let rel = prev.inverse() * now;
        b.reproj = prev_clip * Mat4::from(rel);
        b.view_from_clip = clip.inverse();
        b.prev = Some((now, clip));
    }
}

fn extract(mut commands: Commands, frame: Extract<Res<bevy::diagnostic::FrameCount>>, cams: Extract<Query<(RenderEntity, Option<(&CameraBlur, &BlurPrev)>), With<Camera3d>>>) {
    for (re, blur) in &cams {
        let mut e = commands.entity(re);
        match blur {
            Some((c, b)) if c.samples > 0 && c.shutter > 0.0 => {
                e.insert(ExtractedBlur(BlurUniform {
                    reproj: b.reproj,
                    view_from_clip: b.view_from_clip,
                    params: Vec4::new(c.shutter, c.samples as f32, (frame.0 % 1024) as f32, 0.06),
                }));
            }
            _ => {
                e.remove::<(ExtractedBlur, BlurBuffer)>();
            }
        }
    }
}

fn prepare(mut commands: Commands, device: Res<RenderDevice>, queue: Res<RenderQueue>, views: Query<(Entity, &ExtractedBlur)>) {
    for (e, b) in &views {
        let mut buf = UniformBuffer::from(b.0);
        buf.write_buffer(&device, &queue);
        commands.entity(e).insert(BlurBuffer(buf));
    }
}

#[derive(Resource)]
struct BlurPipeline {
    layout: BindGroupLayoutDescriptor,
    layout_msaa: BindGroupLayoutDescriptor,
    sampler: Sampler,
    shader: Handle<Shader>,
    fullscreen: FullscreenShader,
    ids: HashMap<(TextureFormat, bool), CachedRenderPipelineId>,
}

fn init_pipeline(mut commands: Commands, device: Res<RenderDevice>, assets: Res<AssetServer>, fullscreen: Res<FullscreenShader>) {
    let entries = |msaa: bool| {
        BindGroupLayoutEntries::sequential(
            ShaderStages::FRAGMENT,
            (
                texture_2d(TextureSampleType::Float { filterable: true }),
                if msaa { texture_depth_2d_multisampled() } else { texture_depth_2d() },
                sampler(SamplerBindingType::Filtering),
                uniform_buffer::<BlurUniform>(false),
            ),
        )
    };
    commands.insert_resource(BlurPipeline {
        layout: BindGroupLayoutDescriptor::new("blur_layout", &entries(false)),
        layout_msaa: BindGroupLayoutDescriptor::new("blur_layout_msaa", &entries(true)),
        sampler: device.create_sampler(&SamplerDescriptor {
            mag_filter: bevy::render::render_resource::FilterMode::Linear,
            min_filter: bevy::render::render_resource::FilterMode::Linear,
            ..default()
        }),
        shader: assets.load("embedded://fpv_sim/shaders/blur.wesl"),
        fullscreen: fullscreen.clone(),
        ids: HashMap::new(),
    });
}

impl BlurPipeline {
    fn pipeline(&mut self, cache: &PipelineCache, format: TextureFormat, msaa: bool) -> CachedRenderPipelineId {
        let layout = if msaa { self.layout_msaa.clone() } else { self.layout.clone() };
        let (shader, fullscreen) = (self.shader.clone(), self.fullscreen.clone());
        *self.ids.entry((format, msaa)).or_insert_with(|| {
            cache.queue_render_pipeline(RenderPipelineDescriptor {
                label: Some("camera_blur_pipeline".into()),
                layout: vec![layout],
                vertex: fullscreen.to_vertex_state(),
                fragment: Some(FragmentState {
                    shader,
                    shader_defs: if msaa { vec!["MULTISAMPLED".into()] } else { vec![] },
                    entry_point: Some("main".into()),
                    targets: vec![Some(ColorTargetState { format, blend: None, write_mask: ColorWrites::ALL })],
                    constants: Vec::new(),
                }),
                ..default()
            })
        })
    }
}

fn draw(
    view: ViewQuery<(&ViewTarget, &ViewDepthStencilTexture, &BlurBuffer, &Msaa)>,
    mut pipeline: ResMut<BlurPipeline>,
    cache: Res<PipelineCache>,
    mut ctx: RenderContext,
) {
    let (target, depth, buf, msaa) = view.into_inner();
    let multisampled = msaa.samples() > 1;
    let id = pipeline.pipeline(&cache, target.main_texture_format(), multisampled);
    let (Some(rp), Some(ub), Some(depth_view)) = (cache.get_render_pipeline(id), buf.0.binding(), depth.attachment.depth_stencil_views().depth_only_view()) else {
        return;
    };
    let post = target.post_process_write();
    let layout = if multisampled { &pipeline.layout_msaa } else { &pipeline.layout };
    let bind_group = ctx.render_device().create_bind_group(
        Some("camera_blur_bind_group"),
        &cache.get_bind_group_layout(layout),
        &BindGroupEntries::sequential((post.source, depth_view, &pipeline.sampler, ub)),
    );
    let diagnostics = ctx.diagnostic_recorder();
    let diagnostics = diagnostics.as_deref();
    let span = diagnostics.time_span(ctx.command_encoder(), "camera_blur");
    {
        let mut pass = ctx.command_encoder().begin_render_pass(&RenderPassDescriptor {
            label: Some("camera_blur"),
            color_attachments: &[Some(RenderPassColorAttachment {
                view: post.destination,
                depth_slice: None,
                resolve_target: None,
                ops: Operations { load: LoadOp::Clear(Default::default()), store: StoreOp::Store },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(rp);
        pass.set_bind_group(0, &bind_group, &[]);
        pass.draw(0..3, 0..1);
    }
    span.end(ctx.command_encoder());
}
