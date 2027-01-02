Graph now uses one Rust core for all 66 languages. Engine and family
settings no longer select another parser. Core revision 98 invalidates
earlier graph caches because binding and extraction results can change.
To roll back, install the previous release with its matching companion.
