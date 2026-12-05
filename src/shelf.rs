//! The board's store: objshelf's, on the PC, over the board's flash.

use std::ops::Range;

use objshelf::backend::nor::{NorBackend, NorConfig};
use objshelf::backend::{Usage, Wear};
use objshelf::{ObjShelf, Storable};

use crate::error::Error;
use crate::flash::RemoteFlash;

/// The RAM objshelf keeps objects in: much more than any store, so that nothing waits for room.
const CACHE_BYTES: usize = 64 << 20;

/// The board's objshelf store, mounted by [`Board::mount`](crate::Board::mount): the same
/// objects, of the same types, as the board's firmware sees.
///
/// Objects are reached by name, as with objshelf, without handles. Each change is on the flash
/// when its call returns: there is nothing to flush.
pub struct Shelf {
    shelf: ObjShelf<NorBackend<RemoteFlash>>,
}

impl Shelf {
    pub(crate) fn mount(flash: RemoteFlash, range: Range<u32>) -> Result<Self, Error> {
        let config = NorConfig { flash, range };
        let shelf = ObjShelf::mount(config, CACHE_BYTES, || {})?;
        Ok(Self { shelf })
    }

    /// The names of the objects, sorted.
    pub fn list(&mut self) -> Vec<String> {
        let mut names = objshelf::list(&mut self.shelf);
        names.sort();
        names
    }

    /// The object `name`, of type `T`: objshelf's `with`, returning a copy of the object.
    ///
    /// [`Error::NotFound`] if there is no such object, [`Error::WrongType`] if it was inserted
    /// with another type.
    pub fn read<T: Storable>(&mut self, name: &str) -> Result<T, Error> {
        let handle = objshelf::get::<T, _>(&mut self.shelf, name)?;
        // A copy through postcard, which every stored type supports: `T` needn't be `Clone`.
        let bytes = objshelf::with(&mut self.shelf, &handle, postcard::to_allocvec)?
            .ok_or(Error::Busy)??;
        Ok(postcard::from_bytes(&bytes)?)
    }

    /// Adds the object `name`, written to the flash before this returns.
    ///
    /// [`Error::AlreadyExists`] if an object has this name: [`remove`](Self::remove) it first to
    /// replace it. [`Error::NameTooLong`] past [`objshelf::MAX_NAME_LEN`] bytes. If the write
    /// fails, the object is not added.
    pub fn insert<T: Storable>(&mut self, name: &str, value: T) -> Result<(), Error> {
        let handle = objshelf::insert(&mut self.shelf, name, value)?.ok_or(Error::Busy)?;
        self.flush().inspect_err(|_| {
            // Not written: out of the RAM too, as if never inserted.
            let _ = objshelf::remove(&mut self.shelf, handle);
        })
    }

    /// Removes the object `name`, on the flash before this returns.
    ///
    /// [`Error::NotFound`] if there is no such object. If the write fails, the object is removed
    /// all the same at the next change, or at [`unmount`](Self::unmount).
    pub fn remove(&mut self, name: &str) -> Result<(), Error> {
        // Neither `get` nor `remove` checks the type.
        let handle = objshelf::get::<(), _>(&mut self.shelf, name)?;
        objshelf::remove(&mut self.shelf, handle)?;
        self.flush()
    }

    /// How the flash's space is used.
    pub fn usage(&mut self) -> Usage {
        objshelf::usage(&mut self.shelf)
    }

    /// How worn the flash is: erases so far, kept on the flash.
    pub fn wear(&mut self) -> Option<Wear> {
        objshelf::wear(&mut self.shelf)
    }

    /// Unmounts the store, so that the board can restart.
    pub fn unmount(self) -> Result<(), Error> {
        Ok(self.shelf.unmount()?)
    }

    fn flush(&mut self) -> Result<(), Error> {
        objshelf::flush(&mut self.shelf)?.ok_or(Error::Busy)
    }
}
