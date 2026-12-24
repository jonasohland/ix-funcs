# The MXL libraries and headers without the tools. The mxl package has a single
# output, so its closure contains GStreamer with all plugins.
{
  runCommand,
  patchelf,
  mxl,
}:

runCommand "mxl-sdk-${mxl.version}"
  {
    nativeBuildInputs = [ patchelf ];
    disallowedReferences = [ mxl ];
  }
  ''
    mkdir -p "$out/lib"
    cp -r ${mxl}/include "$out/"
    cp -r ${mxl}/lib/{cmake,pkgconfig} ${mxl}/lib/libmxl*.so* "$out/lib/"
    chmod -R u+w "$out"

    grep -rlIF ${mxl} "$out" | xargs -r sed -i "s|${mxl}|$out|g"
    for lib in $(find "$out/lib" -maxdepth 1 -type f -name '*.so*'); do
      patchelf --set-rpath "$(patchelf --print-rpath "$lib" | sed "s|${mxl}|$out|g")" "$lib"
    done
  ''
