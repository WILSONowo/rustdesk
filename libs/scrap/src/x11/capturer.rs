use super::ffi::*;
use super::Display;
use hbb_common::libc;
use std::{io, ptr, slice};

pub struct Capturer {
    display: Display,
    shmid: i32,
    xcbid: u32,
    buffer: *const u8,

    size: usize,
    previous: Option<usize>,
}

impl Capturer {
    pub fn new(display: Display) -> io::Result<Capturer> {
        // Calculate dimensions.

        let pixel_width = display.pixfmt().bytes_per_pixel();
        let rect = display.rect();
        // X11 scanlines are padded to 32 bits. Alternate complete images in
        // the segment so checking for changes needs no full-frame copy.
        let stride = (rect.w as usize * pixel_width).next_multiple_of(4);
        let size = stride * rect.h as usize;
        if size == 0 || size > u32::MAX as usize / 2 {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let shmid = unsafe {
            libc::shmget(libc::IPC_PRIVATE, size * 2, libc::IPC_CREAT | 0o600)
        };

        if shmid == -1 {
            return Err(io::Error::last_os_error());
        }

        // Attach the segment to a readable address.

        let buffer = unsafe { libc::shmat(shmid, ptr::null(), libc::SHM_RDONLY) } as *mut u8;

        if buffer as isize == -1 {
            let err = io::Error::last_os_error();
            unsafe { libc::shmctl(shmid, libc::IPC_RMID, ptr::null_mut()); }
            return Err(err);
        }

        // Attach the segment to XCB.

        let server = display.server().raw();
        let xcbid = unsafe { xcb_generate_id(server) };
        unsafe {
            xcb_shm_attach(
                server,
                xcbid,
                shmid as u32,
                0, // False, i.e. not read-only.
            );
        }

        let c = Capturer {
            display,
            shmid,
            xcbid,
            buffer,
            size,
            previous: None,
        };
        Ok(c)
    }

    pub fn display(&self) -> &Display {
        &self.display
    }

    fn get_image(&self, offset: usize) -> io::Result<()> {
        let rect = self.display.rect();
        unsafe {
            let request = xcb_shm_get_image_unchecked(
                self.display.server().raw(),
                self.display.root(),
                rect.x,
                rect.y,
                rect.w,
                rect.h,
                !0,
                XCB_IMAGE_FORMAT_Z_PIXMAP,
                self.xcbid,
                offset as u32,
            );
            let response =
                xcb_shm_get_image_reply(self.display.server().raw(), request, ptr::null_mut());
            if response.is_null() {
                return Err(io::ErrorKind::Other.into());
            }
            let size = (*response).size as usize;
            libc::free(response as *mut _);
            if size != self.size { return Err(io::ErrorKind::InvalidData.into()); }
            Ok(())
        }
    }

    pub fn frame<'b>(&'b mut self) -> std::io::Result<&'b [u8]> {
        let offset = if self.previous == Some(0) { self.size } else { 0 };
        self.get_image(offset)?;
        // The reply above completes the write. The returned borrow pins this
        // capturer until the caller has finished converting the picture.
        let result = unsafe { slice::from_raw_parts(self.buffer.add(offset), self.size) };
        if let Some(old) = self.previous {
            let prev = unsafe { slice::from_raw_parts(self.buffer.add(old), self.size) };
            if result == prev { return Err(io::ErrorKind::WouldBlock.into()); }
        }
        self.previous = Some(offset);
        Ok(result)
    }
}

impl Drop for Capturer {
    fn drop(&mut self) {
        unsafe {
            // Detach segment from XCB.
            xcb_shm_detach(self.display.server().raw(), self.xcbid);
            // Detach segment from our space.
            libc::shmdt(self.buffer as *mut _);
            // Destroy the shared memory segment.
            libc::shmctl(self.shmid, libc::IPC_RMID, ptr::null_mut());
        }
    }
}
