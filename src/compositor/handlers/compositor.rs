//! Compositor and SHM buffer handlers

use crate::compositor::{grabs::resize_grab, state::ClientState, Compositor};
use smithay::{
    backend::renderer::utils::on_commit_buffer_handler,
    delegate_compositor, delegate_shm,
    reexports::wayland_server::{
        protocol::{wl_buffer, wl_surface::WlSurface},
        Client, Resource,
    },
    wayland::{
        buffer::BufferHandler,
        compositor::{
            get_parent, is_sync_subsurface, CompositorClientState, CompositorHandler,
            CompositorState,
        },
        shm::{ShmHandler, ShmState},
    },
};

use super::xdg_shell;

impl CompositorHandler for Compositor {
    fn compositor_state(&mut self) -> &mut CompositorState {
        &mut self.compositor_state
    }

    fn client_compositor_state<'a>(&self, client: &'a Client) -> &'a CompositorClientState {
        &client.get_data::<ClientState>().unwrap().compositor_state
    }

    fn destroyed(&mut self, surface: &WlSurface) {
        self.fractional_surfaces.remove(&surface.id());
        if self
            .constraint_target
            .as_ref()
            .is_some_and(|(s, _)| s == surface)
        {
            self.constraint_target = None;
        }
    }

    fn commit(&mut self, surface: &WlSurface) {
        on_commit_buffer_handler::<Self>(surface);
        if self.cursor_status
            == smithay::input::pointer::CursorImageStatus::Surface(surface.clone())
        {
            self.cursor_dirty = true;
        }
        if !is_sync_subsurface(surface) {
            let mut root = surface.clone();
            while let Some(parent) = get_parent(&root) {
                root = parent;
            }
            if let Some(window) = self.window_for_surface(&root) {
                window.on_commit();
                // A geometry-only commit can move the drawn caret even if
                // the client hasn't sent another text-input rectangle.
                if self.device_fit {
                    self.text_input.refresh_caret(&root);
                }
                *self.window_content_seq.entry(root.id()).or_default() += 1;
            }
        };

        xdg_shell::handle_commit(
            &mut self.popups,
            &self.space,
            surface,
            &mut self.taskbar_dirty,
        );
        resize_grab::handle_commit(&mut self.space, surface);

        let id = surface.id();
        if self.dialog_surfaces.contains(&id)
            && !self.placed_dialogs.contains(&id)
            && !self.minimized_windows.contains_key(&id)
        {
            if let Some(window) = self.window_for_surface(surface) {
                if let Some(location) = self.dialog_location(&window) {
                    if self.device_fit {
                        self.shrink_dialog(&window);
                    }
                    self.space.map_element(window, location, false);
                    self.placed_dialogs.insert(id);
                }
            }
        }

        self.needs_redraw = true;
    }
}

impl BufferHandler for Compositor {
    fn buffer_destroyed(&mut self, _buffer: &wl_buffer::WlBuffer) {}
}

impl ShmHandler for Compositor {
    fn shm_state(&self) -> &ShmState {
        &self.shm_state
    }
}

delegate_compositor!(Compositor);
delegate_shm!(Compositor);
