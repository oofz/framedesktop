//! OpenVR controller 3D render model cache and D3D11 mesh upload.

use std::ffi::CString;

use anyhow::Result;
use openvr_sys as sys;
use windows::Win32::Graphics::Direct3D11::{
    ID3D11Buffer, ID3D11Device, D3D11_BIND_INDEX_BUFFER, D3D11_BIND_VERTEX_BUFFER,
};

use crate::scene_panel::PanelVertex;

use super::gpu::{pod_bytes, static_buffer};
use super::session::Vr;

#[derive(Default)]
pub(super) struct ModelCache {
    pub(super) meshes: Vec<RenderMesh>,
    pub(super) noted: Vec<String>,
}

pub(super) struct RenderMesh {
    pub(super) name: String,
    pub(super) vb: ID3D11Buffer,
    pub(super) ib: ID3D11Buffer,
    pub(super) count: u32,
}

pub(super) fn poll_render_model(vr: &Vr, device: &ID3D11Device, cache: &mut ModelCache, name: &str) {
    if cache.meshes.iter().any(|mesh| mesh.name == name) || vr.models.is_null() {
        return;
    }
    let c_name = match CString::new(name) {
        Ok(name) => name,
        Err(_) => return,
    };
    unsafe {
        let Some(load) = (*vr.models).LoadRenderModel_Async else { return };
        let Some(free) = (*vr.models).FreeRenderModel else { return };
        let mut ptr: *mut sys::RenderModel_t = std::ptr::null_mut();
        let err = load(c_name.as_ptr() as *mut _, &mut ptr);
        if err == sys::EVRRenderModelError_VRRenderModelError_Loading {
            return;
        }
        if err != sys::EVRRenderModelError_VRRenderModelError_None || ptr.is_null() {
            note_model(cache, name, format!("scene controller model {name} ({err})"));
            return;
        }
        let copied = copy_render_model(&*ptr);
        free(ptr);
        let Some((verts, indices)) = copied else {
            note_model(cache, name, format!("scene controller model {name} is empty"));
            return;
        };
        match upload_render_mesh(device, name, &verts, &indices) {
            Ok(mesh) => cache.meshes.push(mesh),
            Err(err) => note_model(cache, name, format!("scene controller model {name}: {err:#}")),
        }
    }
}

fn note_model(cache: &mut ModelCache, name: &str, message: String) {
    if cache.noted.iter().any(|item| item == name) {
        return;
    }
    cache.noted.push(name.to_string());
    crate::devlog::error(message);
}

fn copy_render_model(model: &sys::RenderModel_t) -> Option<(Vec<PanelVertex>, Vec<u32>)> {
    if model.rVertexData.is_null()
        || model.rIndexData.is_null()
        || model.unVertexCount == 0
        || model.unTriangleCount == 0
    {
        return None;
    }
    let verts = unsafe { std::slice::from_raw_parts(model.rVertexData, model.unVertexCount as usize) };
    let index_count = model.unTriangleCount as usize * 3;
    let indices = unsafe { std::slice::from_raw_parts(model.rIndexData, index_count) };
    let gpu_verts = verts
        .iter()
        .map(|vert| PanelVertex { pos: vert.vPosition.v, uv: vert.rfTextureCoord })
        .collect();
    let gpu_idx = indices.iter().copied().map(u32::from).collect();
    Some((gpu_verts, gpu_idx))
}

fn upload_render_mesh(
    device: &ID3D11Device,
    name: &str,
    verts: &[PanelVertex],
    indices: &[u32],
) -> Result<RenderMesh> {
    let vb = static_buffer(device, D3D11_BIND_VERTEX_BUFFER.0 as u32, pod_bytes(verts))?;
    let ib = static_buffer(device, D3D11_BIND_INDEX_BUFFER.0 as u32, pod_bytes(indices))?;
    Ok(RenderMesh { name: name.to_string(), vb, ib, count: indices.len() as u32 })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copy_render_model_rejects_null_or_empty_geometry() {
        let empty = sys::RenderModel_t {
            rVertexData: std::ptr::null_mut(),
            unVertexCount: 0,
            rIndexData: std::ptr::null_mut(),
            unTriangleCount: 0,
            diffuseTextureId: 0,
        };
        assert!(copy_render_model(&empty).is_none());
    }
}
