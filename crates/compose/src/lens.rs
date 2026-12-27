//! Glass worked out on the graphics card: what `optics::edge` does, for pieces that move. It knows nothing of windows or of
//! where the picture behind comes from; it draws into whatever it is given.
use smooth_shapes::color::{Color, Palette};
use smooth_shapes::{optics, rect, Rect};
use windows::core::*;
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::Fxc::*;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;

const SOURCE: &str = include_str!("lens.hlsl");
/// Blurred, a picture needs only a quarter of the pixels each way.
const LESS: u32 = 4;

/// A device on the graphics card, built in or not. Without a usable one Windows does the same work on the processor.
pub fn device() -> Result<ID3D11Device> {
    let mut last = Error::empty();
    for kind in [D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP] {
        let mut dev = None;
        // From here on the shaders below can run.
        let levels = [D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_10_1, D3D_FEATURE_LEVEL_10_0];
        match unsafe { D3D11CreateDevice(None, kind, HMODULE::default(), D3D11_CREATE_DEVICE_BGRA_SUPPORT, Some(&levels), D3D11_SDK_VERSION, Some(&mut dev), None, None) } {
            Ok(()) => return dev.ok_or(Error::empty()),
            Err(e) => last = e,
        }
    }
    Err(last)
}

#[repr(C)]
struct Job {
    glass: [f32; 4],
    at: [f32; 4],
    hole: [f32; 4],
    sheen: [f32; 4],
    top: [f32; 4],
    bottom: [f32; 4],
    origin: [f32; 2],
    radius: f32,
    hole_radius: f32,
    k: f32,
    wide: f32,
    dark: f32,
    fade: f32,
    over: f32,
    open: f32,
    joins: f32,
    shine: f32,
    frost: [f32; 4],
    /// Red, green, blue.
    index: [f32; 3],
    soft: f32,
    even: f32,
    whole: f32,
    spare: [f32; 2],
}
#[repr(C)]
struct Pass {
    step: [f32; 2],
    sigma: [f32; 2],
}

/// A texture that is drawn into and then read.
struct Sheet {
    from: ID3D11ShaderResourceView,
    to: ID3D11RenderTargetView,
    size: (u32, u32),
}
/// What lies behind, sharp and ever more blurred. Any number of pieces of glass can be drawn from one, and it can be used again
/// for the next picture: as long as that is of the same size, nothing new is made.
pub struct Scene {
    size: (u32, u32),
    /// The picture as it came. The texture is kept to know it again.
    sharp: Option<(ID3D11Texture2D, ID3D11ShaderResourceView)>,
    small: Sheet,
    spare: Sheet,
    /// Three for whole pieces of glass, two for only their edge.
    steps: Vec<Sheet>,
    /// Half that size again, for what is so blurred that nobody can tell: from the small picture on its way to the last two steps.
    spare_half: Option<Sheet>,
    pub at: Rect,
    /// There are places in it of which nothing is known (`Lens::blank`). In front of them an edge has only its light.
    pub open: bool,
}

/// One piece of glass. Everything in pixels of the screen, but `scale`: pixels per unit of the interface.
pub struct Pane {
    pub glass: Rect,
    pub radius: f32,
    /// A part with round corners that is left out.
    pub hole: Option<(Rect, f32)>,
    pub scale: f32,
    /// How far it goes on beyond its outline. Where the compositor cuts out the shape, the picture must not have a soft edge
    /// of its own as well: what lies under it would shine through there as a line.
    pub over: f32,
}

pub struct Lens {
    pub device: ID3D11Device,
    pub context: ID3D11DeviceContext,
    all: ID3D11VertexShader,
    shrink: ID3D11PixelShader,
    blur: ID3D11PixelShader,
    pane: ID3D11PixelShader,
    ring: ID3D11PixelShader,
    lay: ID3D11PixelShader,
    blank: ID3D11PixelShader,
    desk: ID3D11PixelShader,
    job: ID3D11Buffer,
    pass: ID3D11Buffer,
    near: ID3D11SamplerState,
    over: ID3D11BlendState,
}

fn compile(entry: PCSTR, target: PCSTR) -> Result<ID3DBlob> {
    let (mut out, mut said) = (None, None);
    unsafe {
        D3DCompile(SOURCE.as_ptr() as _, SOURCE.len(), s!("lens.hlsl"), None, None, entry, target, D3DCOMPILE_OPTIMIZATION_LEVEL3, 0, &mut out, Some(&mut said)).inspect_err(|_| {
            let said: Option<ID3DBlob> = said.take();
            eprintln!("lens.hlsl: {}", said.map(|b| String::from_utf8_lossy(bytes(&b)).into_owned()).unwrap_or_default());
        })?;
    }
    out.ok_or(Error::empty())
}
fn bytes(b: &ID3DBlob) -> &[u8] {
    unsafe { std::slice::from_raw_parts(b.GetBufferPointer() as *const u8, b.GetBufferSize()) }
}
fn four(r: Rect) -> [f32; 4] {
    [r.x, r.y, r.w, r.h]
}
fn colour(c: Color) -> [f32; 4] {
    [c.r, c.g, c.b, c.a]
}

/// The parts of `all` that are left around a hole with round corners, in whole points: above, below, left and right of it. All in
/// one where there is no hole.
pub fn bands(all: Rect, hole: Option<(Rect, f32)>) -> [Rect; 4] {
    let none = rect(all.x, all.y, 0.0, 0.0);
    let Some((h, r)) = hole else { return [all, none, none, none] };
    let (l, t, right, b) = ((h.x + r).ceil().max(all.x), (h.y + r).ceil().max(all.y), (h.right() - r).floor().min(all.right()), (h.bottom() - r).floor().min(all.bottom()));
    // The corners belong to the upper and lower one, so that these two can be as low as the frame is wide beside them.
    let (l_in, r_in) = ((h.x + 1.0).ceil().max(all.x), (h.right() - 1.0).floor().min(all.right()));
    if right <= l || b <= t {
        return [all, none, none, none];
    }
    [rect(all.x, all.y, all.w, t - all.y), rect(all.x, b, all.w, all.bottom() - b), rect(all.x, t, l_in - all.x, b - t), rect(r_in, t, all.right() - r_in, b - t)]
}

impl Lens {
    pub fn new(device: ID3D11Device) -> Result<Lens> {
        unsafe {
            let context = device.GetImmediateContext()?;
            let mut all = None;
            device.CreateVertexShader(bytes(&compile(s!("corners"), s!("vs_4_0"))?), None, Some(&mut all))?;
            let shader = |entry: PCSTR| -> Result<ID3D11PixelShader> {
                let mut s = None;
                device.CreatePixelShader(bytes(&compile(entry, s!("ps_4_0"))?), None, Some(&mut s))?;
                s.ok_or(Error::empty())
            };
            let buffer = |size: usize| -> Result<ID3D11Buffer> {
                let d = D3D11_BUFFER_DESC { ByteWidth: size as u32, Usage: D3D11_USAGE_DEFAULT, BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32, ..Default::default() };
                let mut b = None;
                device.CreateBuffer(&d, None, Some(&mut b))?;
                b.ok_or(Error::empty())
            };
            let mut near = None;
            let clamp = D3D11_TEXTURE_ADDRESS_CLAMP;
            let how = D3D11_SAMPLER_DESC { Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR, AddressU: clamp, AddressV: clamp, AddressW: clamp, MaxLOD: f32::MAX, ..Default::default() };
            device.CreateSamplerState(&how, Some(&mut near))?;
            // Premultiplied, one over the other.
            let mut blend = D3D11_BLEND_DESC::default();
            blend.RenderTarget[0] = D3D11_RENDER_TARGET_BLEND_DESC {
                BlendEnable: true.into(),
                SrcBlend: D3D11_BLEND_ONE,
                DestBlend: D3D11_BLEND_INV_SRC_ALPHA,
                BlendOp: D3D11_BLEND_OP_ADD,
                SrcBlendAlpha: D3D11_BLEND_ONE,
                DestBlendAlpha: D3D11_BLEND_INV_SRC_ALPHA,
                BlendOpAlpha: D3D11_BLEND_OP_ADD,
                RenderTargetWriteMask: D3D11_COLOR_WRITE_ENABLE_ALL.0 as u8,
            };
            let mut over = None;
            device.CreateBlendState(&blend, Some(&mut over))?;
            let (shrink, blur, pane, ring, lay, blank, desk) =
                (shader(s!("shrink"))?, shader(s!("blur"))?, shader(s!("pane"))?, shader(s!("ring"))?, shader(s!("lay"))?, shader(s!("blank"))?, shader(s!("desk"))?);
            let (job, pass) = (buffer(size_of::<Job>())?, buffer(size_of::<Pass>())?);
            Ok(Lens { all: all.ok_or(Error::empty())?, near: near.ok_or(Error::empty())?, over: over.ok_or(Error::empty())?, shrink, blur, pane, ring, lay, blank, desk, job, pass, device, context })
        }
    }

    fn texture(&self, w: u32, h: u32, bind: D3D11_BIND_FLAG, px: Option<&[u8]>) -> Result<ID3D11Texture2D> {
        let d = D3D11_TEXTURE2D_DESC {
            Width: w,
            Height: h,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: bind.0 as u32,
            ..Default::default()
        };
        let first = px.map(|p| D3D11_SUBRESOURCE_DATA { pSysMem: p.as_ptr() as _, SysMemPitch: w * 4, SysMemSlicePitch: 0 });
        let mut t = None;
        unsafe { self.device.CreateTexture2D(&d, first.as_ref().map(|f| f as *const _), Some(&mut t))? };
        t.ok_or(Error::empty())
    }
    /// A texture to draw into.
    pub fn canvas(&self, w: u32, h: u32) -> Result<ID3D11Texture2D> {
        self.texture(w, h, D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE, None)
    }
    /// To read from it.
    pub fn view(&self, t: &ID3D11Texture2D) -> Result<ID3D11ShaderResourceView> {
        let mut v = None;
        unsafe { self.device.CreateShaderResourceView(t, None, Some(&mut v))? };
        v.ok_or(Error::empty())
    }
    pub fn target(&self, t: &ID3D11Texture2D) -> Result<ID3D11RenderTargetView> {
        let mut v = None;
        unsafe { self.device.CreateRenderTargetView(t, None, Some(&mut v))? };
        v.ok_or(Error::empty())
    }

    fn sheet(&self, w: u32, h: u32) -> Result<Sheet> {
        let t = self.canvas(w, h)?;
        Ok(Sheet { from: self.view(&t)?, to: self.target(&t)?, size: (w, h) })
    }
    /// A picture of the screen from memory: opaque BGRA with nothing between its lines.
    pub fn upload(&self, w: u32, h: u32, bgra: &[u8]) -> Result<ID3D11Texture2D> {
        if w == 0 || h == 0 || bgra.len() < w as usize * h as usize * 4 {
            return Err(windows::Win32::Foundation::E_INVALIDARG.into());
        }
        self.texture(w, h, D3D11_BIND_SHADER_RESOURCE, Some(bgra))
    }
    /// Make everything ready for glass in front of `picture`, a texture that shaders can read. `at` is the part of the screen it
    /// shows, `blur` how far the middle of the glass blurs it, in pixels of the screen. `kept` is what this returned before.
    pub fn prepare(&self, kept: &mut Option<Scene>, picture: &ID3D11Texture2D, at: Rect, blur: f32) -> Result<()> {
        let mut d = D3D11_TEXTURE2D_DESC::default();
        unsafe { picture.GetDesc(&mut d) };
        // As many times as soft as the one before, like the pictures `optics::edge` is given.
        let full = (blur * d.Width as f32 / at.w.max(1.0) / LESS as f32).max(1.0);
        // Three passes of a box this wide are nearly this Gaussian.
        let sigma = [6.0, 2.4, 1.0].map(|part| {
            let r = (full / part).round().max(1.0);
            (((2.0 * r + 1.0).powi(2) - 1.0) / 4.0).sqrt()
        });
        self.blurs(kept, picture, at, &sigma, sigma[1] > 2.4)
    }
    /// The same for `ring`, which needs only what is near the edge, and that not blurred as far. `k`: pixels per unit.
    pub fn prepare_ring(&self, kept: &mut Option<Scene>, picture: &ID3D11Texture2D, at: Rect, k: f32, cut: &optics::Cut) -> Result<()> {
        self.blurs(kept, picture, at, &cut.blurs(k).map(|px| px / LESS as f32), false)
    }
    /// `sigma`: how far each step is blurred, in points of the small picture.
    fn blurs(&self, kept: &mut Option<Scene>, picture: &ID3D11Texture2D, at: Rect, sigma: &[f32], half: bool) -> Result<()> {
        let mut d = D3D11_TEXTURE2D_DESC::default();
        unsafe { picture.GetDesc(&mut d) };
        let size = (d.Width, d.Height);
        let (w, h) = (d.Width.div_ceil(LESS), d.Height.div_ceil(LESS));
        if kept.as_ref().is_none_or(|s| s.size != size || s.spare_half.is_some() != half || s.steps.len() != sigma.len()) {
            let one = || self.sheet(w, h);
            let less = || if half { self.sheet(w.div_ceil(2), h.div_ceil(2)) } else { self.sheet(w, h) };
            let steps = (0..sigma.len()).map(|i| if i == 0 { one() } else { less() }).collect::<Result<_>>()?;
            *kept = Some(Scene { size, sharp: None, small: one()?, spare: one()?, steps, spare_half: if half { Some(less()?) } else { None }, at, open: false });
        }
        let s = kept.as_mut().ok_or(Error::empty())?;
        if s.sharp.as_ref().is_none_or(|(t, _)| t != picture) {
            s.sharp = Some((picture.clone(), self.view(picture)?));
        }
        s.at = at;
        let sharp = s.sharp.as_ref().map(|p| &p.1).ok_or(Error::empty())?;
        self.pass(&self.shrink, sharp, &s.small, [1.0 / d.Width as f32, 1.0 / d.Height as f32], 1.0);
        // Each goes on from the one before, so that only what is missing has to be added: blurs add up by their squares.
        let (mut from, mut was) = (&s.small, 0.0f32);
        for (i, (to, sigma)) in s.steps.iter().zip(sigma).enumerate() {
            let (spare, k) = s.spare_half.as_ref().filter(|_| i > 0).map_or((&s.spare, 1.0), |h| (h, 0.5));
            let more = (sigma * sigma - was * was).max(0.0).sqrt() * k;
            let (w, h) = spare.size;
            self.pass(&self.blur, &from.from, spare, [1.0 / w as f32, 0.0], more);
            self.pass(&self.blur, &spare.from, to, [0.0, 1.0 / h as f32], more);
            (from, was) = (to, *sigma);
        }
        Ok(())
    }
    fn pass(&self, shader: &ID3D11PixelShader, from: &ID3D11ShaderResourceView, to: &Sheet, step: [f32; 2], sigma: f32) {
        let (w, h) = to.size;
        unsafe { self.context.UpdateSubresource(&self.pass, 0, None, &Pass { step, sigma: [sigma; 2] } as *const _ as _, 0, 0) };
        self.draw(shader, None, &[Some(from.clone())], &to.to, (0.0, 0.0, w as f32, h as f32));
    }
    fn draw(&self, shader: &ID3D11PixelShader, over: Option<&ID3D11BlendState>, from: &[Option<ID3D11ShaderResourceView>], to: &ID3D11RenderTargetView, (x, y, w, h): (f32, f32, f32, f32)) {
        unsafe {
            let c = &self.context;
            c.OMSetRenderTargets(Some(&[Some(to.clone())]), None);
            c.OMSetBlendState(over, None, u32::MAX);
            c.RSSetViewports(Some(&[D3D11_VIEWPORT { TopLeftX: x, TopLeftY: y, Width: w, Height: h, MinDepth: 0.0, MaxDepth: 1.0 }]));
            c.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            c.VSSetShader(&self.all, None);
            c.PSSetShader(shader, None);
            c.PSSetConstantBuffers(0, Some(&[Some(self.job.clone()), Some(self.pass.clone())]));
            c.PSSetSamplers(0, Some(&[Some(self.near.clone())]));
            c.PSSetShaderResources(0, Some(from));
            c.Draw(3, 0);
            // What was read here may be drawn into next.
            c.PSSetShaderResources(0, Some(&[None, None, None, None]));
            c.OMSetRenderTargets(None, None);
        }
    }

    /// Lay a picture over what is in `to`, point for point: `at` is where its corner comes to lie, and only what is in `part` of
    /// the target is touched. What is clear in it stays clear. `by`: how many of its points go on one of the target, 1 for as it is.
    pub fn lay(&self, picture: &ID3D11ShaderResourceView, to: &ID3D11RenderTargetView, at: (i32, i32), part: Rect, by: [f32; 2]) {
        unsafe { self.context.UpdateSubresource(&self.pass, 0, None, &Pass { step: [-at.0 as f32, -at.1 as f32], sigma: by } as *const _ as _, 0, 0) };
        self.draw(&self.lay, Some(&self.over), &[Some(picture.clone())], to, (part.x, part.y, part.w, part.h));
    }
    /// Nothing is known of what is in `part` of the target.
    pub fn blank(&self, to: &ID3D11RenderTargetView, part: Rect) {
        self.draw(&self.blank, None, &[], to, (part.x, part.y, part.w, part.h));
    }
    /// The desktop picture into `part` of the target, whose corner lies at `origin` on the screen. `screen`: the size of that.
    pub fn desk(&self, picture: &ID3D11ShaderResourceView, screen: (f32, f32), to: &ID3D11RenderTargetView, origin: (f32, f32), part: Rect) {
        unsafe { self.context.UpdateSubresource(&self.pass, 0, None, &Pass { step: [origin.0, origin.1], sigma: [screen.0, screen.1] } as *const _ as _, 0, 0) };
        self.draw(&self.desk, None, &[Some(picture.clone())], to, (part.x, part.y, part.w, part.h));
    }

    pub fn clear(&self, to: &ID3D11RenderTargetView) {
        unsafe { self.context.ClearRenderTargetView(to, &[0.0; 4]) };
    }
    /// Draw a whole piece of glass, its edge and its middle, over what is in `to`, a target whose corner lies at `origin` on the
    /// screen. Premultiplied.
    pub fn glass(&self, to: &ID3D11RenderTargetView, origin: (f32, f32), p: &Pane, s: &Scene, pal: &Palette) {
        self.glass_at(to, origin, p, s, pal, 1.0);
    }
    /// The same, mixed with what is there already: at `fade` 1 nothing is left of that. Glass turns light or dark this way.
    pub fn glass_at(&self, to: &ID3D11RenderTargetView, origin: (f32, f32), p: &Pane, s: &Scene, pal: &Palette, fade: f32) {
        self.piece(&self.pane, to, origin, p, s, pal, fade);
    }
    /// Only the edge, up to `fade` over what is there: what Windows blurs is to be seen in the middle. `s` is from `prepare_ring`.
    pub fn ring(&self, to: &ID3D11RenderTargetView, origin: (f32, f32), p: &Pane, s: &Scene, pal: &Palette, fade: f32) {
        self.piece(&self.ring, to, origin, p, s, pal, fade);
    }
    #[allow(clippy::too_many_arguments)]
    fn piece(&self, shader: &ID3D11PixelShader, to: &ID3D11RenderTargetView, origin: (f32, f32), p: &Pane, s: &Scene, pal: &Palette, fade: f32) {
        let Some((_, sharp)) = &s.sharp else { return };
        let ring = *shader == self.ring;
        let whole = ring && pal.cut.whole(p.glass.w / p.scale, p.glass.h / p.scale);
        let (vivid, [a, e, o]) = optics::frost(pal.dark);
        let body = pal.body();
        let [blue, green, red] = pal.cut.indices();
        let job = Job {
            glass: four(p.glass),
            at: four(s.at),
            hole: p.hole.map_or([0.0; 4], |h| four(h.0)),
            sheen: colour(body[0].1),
            top: colour(body[1].1),
            bottom: colour(body[2].1),
            origin: [origin.0, origin.1],
            radius: p.radius,
            hole_radius: p.hole.map_or(0.0, |h| h.1),
            k: p.scale,
            wide: (pal.cut.bevel(p.glass.w / p.scale, p.glass.h / p.scale) * p.scale).max(1.0),
            dark: if pal.dark { 1.0 } else { 0.0 },
            fade,
            over: p.over,
            open: if s.open { 1.0 } else { 0.0 },
            joins: pal.cut.joins,
            shine: pal.cut.shine,
            frost: [vivid, a, e, o],
            index: [red, green, blue],
            soft: pal.cut.soft,
            even: pal.cut.even(),
            whole: if whole { 1.0 } else { 0.0 },
            spare: [0.0; 2],
        };
        let from: Vec<_> = [sharp].into_iter().chain(s.steps.iter().map(|s| &s.from)).map(|v| Some(v.clone())).collect();
        // Whole pixels, with one to spare for the soft outline.
        let more = p.over.ceil() + 1.0;
        let (x, y) = ((p.glass.x - origin.0).floor() - more, (p.glass.y - origin.1).floor() - more);
        unsafe { self.context.UpdateSubresource(&self.job, 0, None, &job as *const _ as _, 0, 0) };
        let all = rect(x, y, p.glass.w.ceil() + 2.0 * more + 1.0, p.glass.h.ceil() + 2.0 * more + 1.0);
        // Within the edge there is nothing of a ring, unless it has all of the glass.
        let flat = p.glass.offset(-origin.0, -origin.1).inset(job.wide, job.wide);
        let flat = (ring && !whole && flat.w > 8.0 && flat.h > 8.0).then(|| (flat, (p.radius.min(p.glass.w / 2.0).min(p.glass.h / 2.0) - job.wide).max(0.0)));
        let hole = p.hole.map(|(h, r)| (h.offset(-origin.0, -origin.1), r)).or(flat);
        for b in bands(all, hole).into_iter().filter(|b| b.w > 0.0 && b.h > 0.0) {
            self.draw(shader, Some(&self.over), &from, to, (b.x, b.y, b.w, b.h));
        }
    }

    fn staging(&self, t: &ID3D11Texture2D) -> Result<ID3D11Texture2D> {
        let mut d = D3D11_TEXTURE2D_DESC::default();
        unsafe { t.GetDesc(&mut d) };
        d.Usage = D3D11_USAGE_STAGING;
        d.BindFlags = 0;
        d.MiscFlags = 0;
        d.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
        let mut copy = None;
        unsafe { self.device.CreateTexture2D(&d, None, Some(&mut copy))? };
        copy.ok_or(Error::empty())
    }
    fn lines(&self, copy: &ID3D11Texture2D, flags: u32) -> Result<Vec<u8>> {
        unsafe {
            let mut d = D3D11_TEXTURE2D_DESC::default();
            copy.GetDesc(&mut d);
            let (w, h) = (d.Width as usize, d.Height as usize);
            let mut m = D3D11_MAPPED_SUBRESOURCE::default();
            self.context.Map(copy, 0, D3D11_MAP_READ, flags, Some(&mut m))?;
            let mut out = Vec::with_capacity(w * h * 4);
            for y in 0..h {
                out.extend_from_slice(std::slice::from_raw_parts((m.pData as *const u8).add(y * m.RowPitch as usize), w * 4));
            }
            self.context.Unmap(copy, 0);
            Ok(out)
        }
    }

    /// What was drawn, back in memory. Slow; for where the picture cannot be shown from the card, and for tests.
    pub fn read(&self, t: &ID3D11Texture2D) -> Result<Vec<u8>> {
        let copy = self.staging(t)?;
        unsafe { self.context.CopyResource(&copy, t) };
        self.lines(&copy, 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use smooth_shapes::color::{rgb, vivid};
    use smooth_shapes::optics::Behind;

    /// Three passes of a box, as `Pixels::blur` does them.
    fn blurred(w: usize, h: usize, px: &[u8], r: isize) -> Vec<u8> {
        let mut p = px.to_vec();
        for _ in 0..3 {
            for (n, lines, step, line) in [(w, h, 4, w * 4), (h, w, w * 4, 4)] {
                let q = p.clone();
                for l in 0..lines {
                    for i in 0..n as isize {
                        for c in 0..4 {
                            let sum: u32 = (-r..=r).map(|o| q[l * line + (i + o).clamp(0, n as isize - 1) as usize * step + c] as u32).sum();
                            p[l * line + i as usize * step + c] = (sum / (2 * r as u32 + 1)) as u8;
                        }
                    }
                }
            }
        }
        p
    }
    fn drawn(lens: &Lens, (w, h): (u32, u32), px: &[u8], blur: f32, pane: Pane, pal: &Palette) -> Vec<u8> {
        let out = lens.canvas(w, h).unwrap();
        let to = lens.target(&out).unwrap();
        let mut scene = None;
        lens.prepare(&mut scene, &lens.upload(w, h, px).unwrap(), rect(0.0, 0.0, w as f32, h as f32), blur).unwrap();
        lens.clear(&to);
        lens.glass(&to, (0.0, 0.0), &pane, scene.as_ref().unwrap(), pal);
        lens.read(&out).unwrap()
    }
    /// The compositor cuts the glass out and has other layers under it. Those must not be seen at the edge.
    #[test]
    fn nothing_shines_through_where_the_glass_is_cut_out() {
        let lens = Lens::new(device().unwrap()).unwrap();
        let glass = rect(20.0, 20.0, 120.0, 36.0);
        let seen = |over: f32| {
            let px = drawn(&lens, (160, 80), &[230, 230, 230, 255].repeat(160 * 80), 8.0, Pane { glass, radius: 18.0, hole: None, scale: 1.0, over }, &Palette::new(false, vivid(rgb(0x3b82f6)), 0.0));
            // All points of which the shape has a part.
            let touched = |x: usize, y: usize| {
                let (x, y) = ((x as f32 + 0.5 - 80.0).abs() - 42.0, (y as f32 + 0.5 - 38.0).abs());
                x.max(0.0).hypot(y) < 18.5
            };
            (0..160 * 80).filter(|i| touched(i % 160, i / 160)).map(|i| px[i * 4 + 3]).min().unwrap()
        };
        assert!(seen(0.0) < 128, "this is how black came through");
        assert_eq!(seen(3.0), 255);
    }
    #[test]
    fn round_corners_of_windows_are_not_black() {
        let lens = Lens::new(device().unwrap()).unwrap();
        let to = lens.canvas(8, 4).unwrap();
        let window: Vec<u8> = [[0, 0, 0, 0], [10, 20, 30, 255], [40, 0, 0, 128], [1, 2, 3, 255]].concat().repeat(4);
        let wall = lens.upload(8, 4, &[200, 200, 200, 255].repeat(32)).unwrap();
        unsafe { lens.context.CopyResource(&to, &wall) };
        // Its first column hangs out on the left.
        let picture = lens.view(&lens.upload(4, 4, &window).unwrap()).unwrap();
        let part = |x: i32, from: f32, wide: f32| lens.lay(&picture, &lens.target(&to).unwrap(), (x, 1), rect(from, 1.0, wide, 3.0), [1.0; 2]);
        part(-1, 0.0, 3.0);
        part(4, 4.0, 4.0);
        let px = lens.read(&to).unwrap();
        let at = |x: usize, y: usize| px[(y * 8 + x) * 4..][..4].to_vec();
        assert_eq!(at(0, 0), [200, 200, 200, 255], "above it");
        assert_eq!(at(0, 1), [10, 20, 30, 255]);
        assert!(at(1, 2)[0].abs_diff(140) < 2 && at(1, 2)[1].abs_diff(100) < 2, "{:?}", at(1, 2));
        assert_eq!(at(4, 3), [200, 200, 200, 255], "its corner is clear");
        assert_eq!(at(7, 3), [1, 2, 3, 255]);
    }
    #[test]
    fn a_window_that_windows_enlarges_fills_its_place() {
        let lens = Lens::new(device().unwrap()).unwrap();
        let to = lens.canvas(8, 8).unwrap();
        let window: Vec<u8> = [[10, 20, 30, 255], [10, 20, 30, 255], [200, 100, 50, 255], [200, 100, 50, 255]].concat().repeat(4);
        let picture = lens.view(&lens.upload(4, 4, &window).unwrap()).unwrap();
        lens.lay(&picture, &lens.target(&to).unwrap(), (0, 0), rect(0.0, 0.0, 8.0, 8.0), [0.5; 2]);
        let px = lens.read(&to).unwrap();
        let at = |x: usize, y: usize| px[(y * 8 + x) * 4..][..4].to_vec();
        assert_eq!((at(0, 0), at(2, 7)), (vec![10, 20, 30, 255], vec![10, 20, 30, 255]));
        assert_eq!((at(5, 0), at(7, 7)), (vec![200, 100, 50, 255], vec![200, 100, 50, 255]));
    }
    #[test]
    fn the_card_and_the_processor_agree() {
        let lens = Lens::new(device().unwrap()).unwrap();
        let (w, h) = (480usize, 320usize);
        let px: Vec<u8> = (0..w * h)
            .flat_map(|i| {
                let (x, y) = (i % w, i / w);
                let c = if (x / 40 + y / 40) % 2 == 0 { rgb(0xe07030) } else { rgb(0x2050b0) };
                [c.b, c.g, c.r, 1.0].map(|v| (v * 255.0) as u8)
            })
            .collect();
        let at = rect(0.0, 0.0, w as f32, h as f32);
        let (glass, radius, k, blur) = (rect(60.0, 50.0, 360.0, 220.0), 24.0, 1.0, 12.0);
        // The same pictures for the processor.
        let (sw, sh) = (w / 4, h / 4);
        let small: Vec<u8> = (0..sw * sh * 4)
            .map(|i| {
                let (x, y, c) = (i / 4 % sw, i / 4 / sw, i % 4);
                ((0..16).map(|n| px[((y * 4 + n / 4) * w + x * 4 + n % 4) * 4 + c] as u32).sum::<u32>() / 16) as u8
            })
            .collect();
        let soft: Vec<Vec<u8>> = [1, 1, 3].map(|r| blurred(sw, sh, &small, r)).into();
        for (dark, shade) in [(false, 0.0), (true, 0.0), (true, 0.4)] {
            let pal = Palette::new(dark, vivid(rgb(0x3080f0)), shade);
            let seen: Vec<u8> = soft[2]
                .chunks(4)
                .flat_map(|q| {
                    let c = optics::seen([q[0], q[1], q[2]].map(|v| v as f32 / 255.0), &pal).map(|v| (v * 255.0).round() as u8);
                    [c[0], c[1], c[2], 255]
                })
                .collect();
            let big = Behind { w: w as u32, h: h as u32, bgra: &px, at };
            let less = |b| Behind { w: sw as u32, h: sh as u32, bgra: b, at };
            let want = optics::edge(glass, radius, k, &[big, less(&soft[0]), less(&soft[1])], &less(&seen), &pal);
            let got = drawn(&lens, (w as u32, h as u32), &px, blur, Pane { glass, radius, hole: None, scale: k, over: 0.0 }, &pal);
            assert_eq!(got[(10 * w + 10) * 4 + 3], 0, "nothing beside the glass");
            assert_eq!(got[(160 * w + 240) * 4 + 3], 255, "the middle is there");
            let (mut sum, mut n, mut worst) = (0u64, 0u64, 0u8);
            let gw = glass.w as usize;
            for y in 0..glass.h as usize {
                for x in 0..gw {
                    let (a, b) = (&want[(y * gw + x) * 4..][..4], &got[((y + 50) * w + x + 60) * 4..][..4]);
                    // Where the processor paints fully, and away from the smooth outline only the card has.
                    if a[3] == 255 && b[3] == 255 {
                        for c in 0..3 {
                            let d = a[c].abs_diff(b[c]);
                            (sum, n, worst) = (sum + d as u64, n + 1, worst.max(d));
                        }
                    }
                }
            }
            let mean = sum as f64 / n as f64;
            println!("dark {dark}, shade {shade}: {mean:.2} on the whole, {worst} at worst, {n} values");
            assert!(n > 40_000 && mean < 3.0, "{mean} of 255 apart");
        }
    }
    /// The same for glass in which Windows shows the rest. Here it also matters how much of that the edge lets through.
    #[test]
    fn card_and_processor_agree_about_the_edge_alone() {
        let lens = Lens::new(device().unwrap()).unwrap();
        let (w, h) = (480usize, 320usize);
        let px: Vec<u8> = (0..w * h)
            .flat_map(|i| {
                let c = if (i % w / 40 + i / w / 40) % 2 == 0 { rgb(0xe07030) } else { rgb(0x2050b0) };
                [c.b, c.g, c.r, 1.0].map(|v| (v * 255.0) as u8)
            })
            .collect();
        let at = rect(0.0, 0.0, w as f32, h as f32);
        let (panel, k) = ((rect(60.0, 50.0, 360.0, 220.0), 24.0), 1.0);
        let pill = (rect(60.0, 50.0, 360.0, 50.0), 25.0);
        fn less(b: &[u8], at: Rect) -> Behind<'_> {
            Behind { w: (at.w / 4.0) as u32, h: (at.h / 4.0) as u32, bgra: b, at }
        }
        let other = optics::Cut { wide: 32.0, index: 1.8, parts: 1.6, soft: 0.3, joins: 0.95, shine: 0.5, gradual: 0.6 };
        for ((glass, radius), dark, cut) in [(panel, false, optics::Cut::USUAL), (panel, true, optics::Cut::PLAIN), (panel, true, other), (pill, true, optics::Cut::USUAL), (pill, false, other)] {
            let mut scene = None;
            lens.prepare_ring(&mut scene, &lens.upload(w as u32, h as u32, &px).unwrap(), at, k, &cut).unwrap();
            // The processor gets the pictures that the card has blurred.
            let scene = scene.unwrap();
            let soft: Vec<Vec<u8>> = scene.steps.iter().map(|s| lens.read(&unsafe { s.to.GetResource() }.unwrap().cast().unwrap()).unwrap()).collect();
            let pal = Palette { cut, ..Palette::new(dark, vivid(rgb(0x3080f0)), 0.2) };
            let want = optics::ring(glass, radius, k, &[Behind { w: w as u32, h: h as u32, bgra: &px, at }, less(&soft[0], at), less(&soft[1], at)], &pal);
            let out = lens.canvas(w as u32, h as u32).unwrap();
            let to = lens.target(&out).unwrap();
            lens.clear(&to);
            lens.ring(&to, (0.0, 0.0), &Pane { glass, radius, hole: None, scale: k, over: 3.0 }, &scene, &pal, 1.0);
            let got = lens.read(&out).unwrap();
            let middle = (glass.cy() as usize * w + 240) * 4 + 3;
            assert_eq!(got[middle], if glass == pill.0 { 255 } else { 0 }, "only something low has an edge in its middle");
            let (mut sum, mut n, mut worst) = (0u64, 0u64, 0u8);
            let gw = glass.w as usize;
            for y in 0..glass.h as usize {
                for x in 0..gw {
                    let (a, b) = (&want[(y * gw + x) * 4..][..4], &got[((y + 50) * w + x + 60) * 4..][..4]);
                    if a[3] > 0 && b[3] > 0 {
                        for c in 0..4 {
                            let d = a[c].abs_diff(b[c]);
                            (sum, n, worst) = (sum + d as u64, n + 1, worst.max(d));
                        }
                    }
                }
            }
            let mean = sum as f64 / n as f64;
            println!("edge, dark {dark}: {mean:.2} on the whole, {worst} at worst, {n} values");
            assert!(n > 60_000 && mean < 3.0, "{mean} of 255 apart");
        }
    }
    #[test]
    fn the_bands_leave_out_the_middle_and_nothing_twice() {
        let (all, hole) = (rect(0.0, 0.0, 200.0, 150.0), rect(14.0, 14.0, 172.0, 122.0));
        let b = bands(all, Some((hole, 8.0)));
        for y in 0..150 {
            for x in 0..200 {
                let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
                let n = b.iter().filter(|r| px > r.x && px < r.right() && py > r.y && py < r.bottom()).count();
                let inside = px > hole.x + 1.0 && px < hole.right() - 1.0 && py > hole.y + 8.0 && py < hole.bottom() - 8.0;
                assert_eq!(n, !inside as usize, "{x} {y}");
            }
        }
        assert_eq!(bands(all, None)[0], all);
    }
    #[test]
    fn a_hole_stays_empty() {
        let lens = Lens::new(device().unwrap()).unwrap();
        let at = rect(0.0, 0.0, 200.0, 200.0);
        let pal = Palette::new(true, vivid(rgb(0x3080f0)), 0.0);
        let hole = Some((at.inset(14.0, 14.0), 8.0));
        let px = drawn(&lens, (200, 200), &[120, 90, 200, 255].repeat(200 * 200), 8.0, Pane { glass: at, radius: 22.0, hole, scale: 1.0, over: 0.0 }, &pal);
        let a = |x: usize, y: usize| px[(y * 200 + x) * 4 + 3];
        // Its outline fades out without a dark seam: every point has the colour of the glass for as much as it covers.
        assert!(px.chunks(4).any(|p| p[3] > 0 && p[3] < 255));
        assert!(px.chunks(4).all(|p| p[2] as f32 >= p[3] as f32 * 0.55 - 1.0 && p[2] <= p[3]), "premultiplied");
        assert_eq!((a(100, 100), a(100, 16), a(0, 0)), (0, 0, 0));
        assert_eq!((a(100, 7), a(7, 100), a(193, 100)), (255, 255, 255));
    }
    #[test]
    fn light_glass_turns_dark_by_and_by() {
        let Ok(lens) = device().and_then(Lens::new) else { return println!("not here") };
        let at = rect(0.0, 0.0, 120.0, 80.0);
        let behind = lens.upload(120, 80, &[90, 140, 60, 255].repeat(120 * 80)).unwrap();
        let mut scene = None;
        lens.prepare(&mut scene, &behind, at, 8.0).unwrap();
        let pals = [false, true].map(|d| Palette::new(d, rgb(0x3080f0), 0.6));
        let pane = Pane { glass: at.inset(10.0, 10.0), radius: 16.0, hole: None, scale: 1.0, over: 0.0 };
        let look = |fade: f32| {
            let t = lens.canvas(120, 80).unwrap();
            let to = lens.target(&t).unwrap();
            lens.clear(&to);
            lens.glass(&to, (0.0, 0.0), &pane, scene.as_ref().unwrap(), &pals[0]);
            lens.glass_at(&to, (0.0, 0.0), &pane, scene.as_ref().unwrap(), &pals[1], fade);
            let px = lens.read(&t).unwrap();
            // In the middle and near the rim.
            [(60, 40), (60, 12)].map(|(x, y): (usize, usize)| (px[(y * 120 + x) * 4 + 1] as f32, px[(y * 120 + x) * 4 + 3]))
        };
        let (light, half, dark) = (look(0.0), look(0.5), look(1.0));
        for i in 0..2 {
            assert!(light[i].0 > dark[i].0 + 20.0, "{light:?} {dark:?}");
            assert!((half[i].0 - (light[i].0 + dark[i].0) / 2.0).abs() < 2.5, "{light:?} {half:?} {dark:?}");
            assert_eq!(half[i].1, 255, "it never gets thin");
        }
    }
    /// What each part of a picture costs. `cargo test -- --ignored --nocapture costs`
    #[test]
    #[ignore = "only measures"]
    fn costs() {
        let lens = Lens::new(device().unwrap()).unwrap();
        let pal = Palette::new(true, rgb(0x3080f0), 0.0);
        let bar: Vec<_> = [(20.0, 60.0), (700.0, 700.0), (1500.0, 420.0), (2100.0, 430.0)].map(|(x, w)| (rect(x, 130.0, w, 66.0), 28.0)).to_vec();
        for (name, w, h, panes) in [("bar", 2560u32, 220u32, bar), ("panel", 960, 840, vec![(rect(40.0, 40.0, 880.0, 760.0), 40.0)])] {
            let at = rect(0.0, 0.0, w as f32, h as f32);
            let px: Vec<u8> = (0..w * h).flat_map(|i| [(i % 251) as u8, (i % 241) as u8, (i % 239) as u8, 255]).collect();
            let from = lens.upload(w, h, &px).unwrap();
            let (behind, out) = (lens.canvas(w, h).unwrap(), lens.canvas(w, h).unwrap());
            let to = lens.target(&out).unwrap();
            let mut scene = None;
            let time = |f: &mut dyn FnMut()| {
                f();
                lens.read(&out).unwrap();
                let t = std::time::Instant::now();
                for _ in 0..20 {
                    f();
                }
                lens.read(&out).unwrap();
                t.elapsed().as_secs_f32() * 50.0
            };
            let copy = time(&mut || unsafe { lens.context.CopyResource(&behind, &from) });
            let blur = time(&mut || lens.prepare(&mut scene, &behind, at, 25.0).unwrap());
            let glass = time(&mut || {
                lens.clear(&to);
                for (r, q) in &panes {
                    lens.glass(&to, (0.0, 0.0), &Pane { glass: *r, radius: *q, hole: None, scale: 1.5, over: 0.0 }, scene.as_ref().unwrap(), &pal);
                }
            });
            let mut near = None;
            let edges = [optics::Cut::PLAIN, optics::Cut::USUAL, optics::Cut { gradual: 1.0, ..optics::Cut::USUAL }].map(|cut| {
                let pal = Palette { cut, ..pal };
                time(&mut || {
                    lens.prepare_ring(&mut near, &behind, at, 1.5, &cut).unwrap();
                    lens.clear(&to);
                    for (r, q) in &panes {
                        lens.ring(&to, (0.0, 0.0), &Pane { glass: *r, radius: *q, hole: None, scale: 1.5, over: 0.0 }, near.as_ref().unwrap(), &pal, 1.0);
                    }
                })
            });
            println!("{name}: copy {copy:.2} ms, blur {blur:.2} ms, glass {glass:.2} ms; its edge alone, blur and all: {edges:.2?} ms");
        }
    }
}
