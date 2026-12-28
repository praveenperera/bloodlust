reviewed! {
    // only an address, reference or size is computed
    Address "core::ptr::const_ptr::_::add" => "c.add(0)";
    Address "core::ptr::const_ptr::_::sub" => "c.sub(0)";
    Address "core::ptr::const_ptr::_::offset" => "c.offset(0)";
    Address "core::ptr::const_ptr::_::byte_add" => "c.byte_add(0)";
    Address "core::ptr::const_ptr::_::byte_sub" => "c.byte_sub(0)";
    Address "core::ptr::const_ptr::_::byte_offset" => "c.byte_offset(0)";
    Address "core::ptr::const_ptr::_::byte_offset_from" => "c.byte_offset_from(p)";
    Address "core::ptr::const_ptr::_::byte_offset_from_unsigned" => "c.byte_offset_from_unsigned(p)";
    Address "core::ptr::const_ptr::_::as_ref" => "c.as_ref()";
    Address "core::ptr::const_ptr::_::as_ref_unchecked" => "c.as_ref_unchecked()";
    Address "core::ptr::mut_ptr::_::add" => "p.add(0)";
    Address "core::ptr::mut_ptr::_::sub" => "p.sub(0)";
    Address "core::ptr::mut_ptr::_::offset" => "p.offset(0)";
    Address "core::ptr::mut_ptr::_::byte_add" => "p.byte_add(0)";
    Address "core::ptr::mut_ptr::_::byte_sub" => "p.byte_sub(0)";
    Address "core::ptr::mut_ptr::_::byte_offset" => "p.byte_offset(0)";
    Address "core::ptr::mut_ptr::_::byte_offset_from" => "p.byte_offset_from(p)";
    Address "core::ptr::mut_ptr::_::byte_offset_from_unsigned" => "p.byte_offset_from_unsigned(p)";
    Address "core::ptr::mut_ptr::_::as_ref" => "p.as_ref()";
    Address "core::ptr::mut_ptr::_::as_mut" => "p.as_mut()";
    Address "core::ptr::mut_ptr::_::as_ref_unchecked" => "p.as_ref_unchecked()";
    Address "core::ptr::mut_ptr::_::as_mut_unchecked" => "p.as_mut_unchecked()";
    Address "core::ptr::non_null::NonNull::add" => "n.add(0)";
    Address "core::ptr::non_null::NonNull::sub" => "n.sub(0)";
    Address "core::ptr::non_null::NonNull::offset" => "n.offset(0)";
    Address "core::ptr::non_null::NonNull::byte_add" => "n.byte_add(0)";
    Address "core::ptr::non_null::NonNull::byte_sub" => "n.byte_sub(0)";
    Address "core::ptr::non_null::NonNull::byte_offset" => "n.byte_offset(0)";
    Address "core::ptr::non_null::NonNull::byte_offset_from" => "n.byte_offset_from(n)";
    Address "core::ptr::non_null::NonNull::byte_offset_from_unsigned" => "n.byte_offset_from_unsigned(n)";
    Address "core::ptr::non_null::NonNull::as_ref" => "n.as_ref()";
    Address "core::ptr::non_null::NonNull::as_mut" => "n.as_mut()";
    Address "core::ptr::non_null::NonNull::new_unchecked" => "NonNull::new_unchecked(p)";
    Address "core::mem::size_of_val_raw" => "mem::size_of_val_raw(c)";
    Address "core::mem::align_of_val_raw" => "mem::align_of_val_raw(c)";
    Address "core::alloc::layout::Layout::for_value_raw" => "std::alloc::Layout::for_value_raw(c)";
    Address "core::cell::RefCell::try_borrow_unguarded" => "r.try_borrow_unguarded()";
    Address "core::cell::UnsafeCell::as_ref_unchecked" => "u.as_ref_unchecked()";
    Address "core::cell::UnsafeCell::as_mut_unchecked" => "u.as_mut_unchecked()";
    Address "core::slice::raw::from_raw_parts" => "std::slice::from_raw_parts(p, 0)";
    Address "core::slice::raw::from_raw_parts_mut" => "std::slice::from_raw_parts_mut(p, 0)";
    Address "core::pin::Pin::get_unchecked_mut" => "pin.get_unchecked_mut()";
    Address "core::pin::Pin::map_unchecked" => "pin.as_ref().map_unchecked(|x| x)";
    Address "core::pin::Pin::map_unchecked_mut" => "pin.map_unchecked_mut(|x| x)";
    Address "core::slice::[]::get_unchecked" => "s.get_unchecked(0)";
    Address "core::slice::[]::get_unchecked_mut" => "s.get_unchecked_mut(0)";
    Address "core::slice::[]::split_at_unchecked" => "s.split_at_unchecked(0)";
    Address "core::slice::[]::split_at_mut_unchecked" => "s.split_at_mut_unchecked(0)";
    Address "core::slice::[]::get_disjoint_unchecked_mut" => "s.get_disjoint_unchecked_mut([0])";
    Address "core::slice::[]::as_chunks_unchecked" => "s.as_chunks_unchecked::<1>()";
    Address "core::slice::[]::as_chunks_unchecked_mut" => "s.as_chunks_unchecked_mut::<1>()";
    Address "core::mem::maybe_uninit::MaybeUninit::assume_init_ref" => "x.assume_init_ref()";
    Address "core::mem::maybe_uninit::MaybeUninit::assume_init_mut" => "x.assume_init_mut()";
    Address "core::mem::maybe_uninit::[]::assume_init_ref" => "xs.assume_init_ref()";
    Address "core::mem::maybe_uninit::[]::assume_init_mut" => "xs.assume_init_mut()";

    // the pin macro expands in the caller
    Address "core::pin::pin_new_unchecked_in_helper" => "std::pin::pin!(v)";

    // the body passes the same type to a summarized read, copy, replacement or write
    Forward "core::ptr::const_ptr::_::read" => "c.read()";
    Forward "core::ptr::const_ptr::_::read_volatile" => "c.read_volatile()";
    Forward "core::ptr::const_ptr::_::read_unaligned" => "c.read_unaligned()";
    Forward "core::ptr::const_ptr::_::copy_to_nonoverlapping" => "c.copy_to_nonoverlapping(p, 0)";
    Forward "core::ptr::mut_ptr::_::read" => "p.read()";
    Forward "core::ptr::mut_ptr::_::read_volatile" => "p.read_volatile()";
    Forward "core::ptr::mut_ptr::_::read_unaligned" => "p.read_unaligned()";
    Forward "core::ptr::mut_ptr::_::copy_to_nonoverlapping" => "p.copy_to_nonoverlapping(p, 0)";
    Forward "core::ptr::mut_ptr::_::copy_from_nonoverlapping" => "p.copy_from_nonoverlapping(p, 0)";
    Forward "core::ptr::mut_ptr::_::write" => "p.write(v)";
    Forward "core::ptr::mut_ptr::_::replace" => "p.replace(v)";
    Forward "core::ptr::non_null::NonNull::read" => "n.read()";
    Forward "core::ptr::non_null::NonNull::read_volatile" => "n.read_volatile()";
    Forward "core::ptr::non_null::NonNull::read_unaligned" => "n.read_unaligned()";
    Forward "core::ptr::non_null::NonNull::copy_to_nonoverlapping" => "n.copy_to_nonoverlapping(n, 0)";
    Forward "core::ptr::non_null::NonNull::copy_from_nonoverlapping" => "n.copy_from_nonoverlapping(n, 0)";
    Forward "core::ptr::non_null::NonNull::write" => "n.write(v)";
    Forward "core::ptr::non_null::NonNull::replace" => "n.replace(v)";
    Forward "core::mem::maybe_uninit::MaybeUninit::assume_init_read" => "x.assume_init_read()";
    Forward "core::mem::manually_drop::ManuallyDrop::take" => "ManuallyDrop::take(m)";
    Forward "core::cell::UnsafeCell::replace" => "u.replace(v)";

    // the owner is returned, its count is updated or its drop glue runs
    Owner "core::ptr::mut_ptr::_::drop_in_place" => "p.drop_in_place()";
    Owner "core::ptr::non_null::NonNull::drop_in_place" => "n.drop_in_place()";
    Owner "core::mem::maybe_uninit::MaybeUninit::assume_init_drop" => "x.assume_init_drop()";
    Owner "core::mem::maybe_uninit::[]::assume_init_drop" => "xs.assume_init_drop()";
    Owner "core::ptr::drop_in_place" => "ptr::drop_in_place(p)";
    Owner "core::mem::maybe_uninit::MaybeUninit::assume_init" => "x.assume_init()";
    Owner "core::mem::manually_drop::ManuallyDrop::drop" => "ManuallyDrop::drop(m)";
    Owner "core::option::Option::unwrap_unchecked" => "Some(v).unwrap_unchecked()";
    Owner "core::result::Result::unwrap_unchecked" => "Ok::<_, ()>(v).unwrap_unchecked()";
    Owner "core::result::Result::unwrap_err_unchecked" => "Err::<(), _>(v).unwrap_err_unchecked()";
    Owner "core::pin::Pin::new_unchecked" => "Pin::new_unchecked(bx)";
    Owner "core::pin::Pin::into_inner_unchecked" => "Pin::into_inner_unchecked(bpin)";
    Owner "alloc::boxed::Box::from_raw" => "Box::from_raw(p)";
    Owner "alloc::boxed::Box::from_raw_in" => "Box::from_raw_in(p, std::alloc::Global)";
    Owner "alloc::boxed::Box::from_non_null" => "Box::from_non_null(n)";
    Owner "alloc::boxed::Box::from_non_null_in" => "Box::from_non_null_in(n, std::alloc::Global)";
    Owner "alloc::vec::Vec::from_raw_parts" => "Vec::from_raw_parts(p, 0, 0)";
    Owner "alloc::vec::Vec::from_raw_parts_in" => "Vec::from_raw_parts_in(p, 0, 0, std::alloc::Global)";
    Owner "alloc::vec::Vec::from_parts" => "Vec::from_parts(n, 0, 0)";
    Owner "alloc::vec::Vec::from_parts_in" => "Vec::from_parts_in(n, 0, 0, std::alloc::Global)";
    Owner "alloc::boxed::Box::assume_init" => "bx.assume_init()", "bxs.assume_init()";
    Owner "alloc::rcs::rc::Rc::assume_init" => "rc.assume_init()", "rcs.assume_init()";
    Owner "alloc::rcs::rc::Rc::from_raw" => "Rc::from_raw(c)";
    Owner "alloc::rcs::rc::Rc::increment_strong_count" => "Rc::increment_strong_count(c)";
    Owner "alloc::rcs::rc::Rc::decrement_strong_count" => "Rc::decrement_strong_count(c)";
    Owner "alloc::rcs::rc::Weak::from_raw" => "std::rc::Weak::from_raw(c)";
    Owner "alloc::rcs::arc::Arc::assume_init" => "arc.assume_init()", "arcs.assume_init()";
    Owner "alloc::rcs::arc::Arc::from_raw" => "Arc::from_raw(c)";
    Owner "alloc::rcs::arc::Arc::increment_strong_count" => "Arc::increment_strong_count(c)";
    Owner "alloc::rcs::arc::Arc::decrement_strong_count" => "Arc::decrement_strong_count(c)";
    Owner "alloc::rcs::arc::Weak::from_raw" => "std::sync::Weak::from_raw(c)";

    // the thread-local key stores the accessor address. The accessor returns a pointer
    @internal {
        "std::thread::local::LocalKey::new",
        "std::sys::thread_local::native::eager::Storage::get",
    }
}
