Tuple element names are not types: in `(int Mode, string Label) Get()` and
Take's parameter, Mode and Label are element names. The output emits
RETURNS_TYPE/USES_TYPE Get -> class Mode and class Label, and
PARAM_TYPE/USES_TYPE Take -> Mode and Label. Those edges should be absent,
while Get2 -> Real is correct.
