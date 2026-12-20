//! `with_*` setters for the public fields of the toolkit's settings structs.
//!
//! Those structs are `#[non_exhaustive]`, so that a new field is not a breaking change:
//! other crates make them with `Default` or `new` and change them with the setters (or by
//! assigning the field), never with a struct literal.

/// Implements `with_*` setters for public fields of a struct, each documented as setting its
/// field. A field of type `Option<T>` is listed as `name: Some(T)`; its setter takes a `T` or an
/// `Option<T>`, so `None` clears it.
///
/// ```ignore
/// with_setters!(Fog {
///     with_density(density): f32,
///     with_height(height): Some(HeightFog),
/// });
/// with_setters!(<'a> MaterialDesc<'a> { with_blend(blend): MaterialBlend });
/// ```
#[doc(hidden)]
#[macro_export]
macro_rules! with_setters {
    ($(<$lt:lifetime>)? $ty:ty { $($body:tt)* }) => {
        impl$(<$lt>)? $ty {
            $crate::with_setters!(@fields $($body)*);
        }
    };
    (@fields) => {};
    (@fields $setter:ident($field:ident): Some($t:ty) $(, $($rest:tt)*)?) => {
        #[doc = concat!("Sets [`Self::", stringify!($field), "`]: a value, or `None`.")]
        #[must_use]
        pub fn $setter(mut self, $field: impl Into<Option<$t>>) -> Self {
            self.$field = $field.into();
            self
        }
        $crate::with_setters!(@fields $($($rest)*)?);
    };
    (@fields $setter:ident($field:ident): $t:ty $(, $($rest:tt)*)?) => {
        #[doc = concat!("Sets [`Self::", stringify!($field), "`].")]
        #[must_use]
        pub fn $setter(mut self, $field: $t) -> Self {
            self.$field = $field;
            self
        }
        $crate::with_setters!(@fields $($($rest)*)?);
    };
}
