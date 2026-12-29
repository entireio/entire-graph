Map custom file extensions to existing parsers with
`ENTIRE_GRAPH_EXTENSION_ALIASES`, for example `.pycustom=Python`.
The core identity revision advances because file routing and import
resolution now use these mappings. The graph keeps original file paths
and caches results separately for each configuration.
