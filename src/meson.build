pkgdatadir = get_option('prefix') / get_option('datadir') / meson.project_name()
localedir = get_option('prefix') / get_option('localedir')
gnome = import('gnome')

gnome.compile_resources('loci',
  'loci.gresource.xml',
  gresource_bundle: true,
  install: true,
  install_dir: pkgdatadir,
)

cargo_bin  = find_program('cargo')
cargo_opt  = [ '--manifest-path', meson.project_source_root() / 'Cargo.toml' ]
cargo_opt += [ '--target-dir', meson.project_build_root() / 'src' ]
cargo_env  = [
  'CARGO_HOME=' + meson.project_build_root() / 'cargo-home',
  'LOCI_VERSION=' + meson.project_version(),
  'LOCI_GETTEXT_PACKAGE=loci',
  'LOCI_LOCALEDIR=' + localedir,
  'LOCI_PKGDATADIR=' + pkgdatadir,
]

if get_option('buildtype') == 'release'
  cargo_opt += [ '--release' ]
  rust_target = 'release'
else
  rust_target = 'debug'
endif

rust_binary = meson.project_build_root() / 'src' / rust_target / meson.project_name()

cargo_build = custom_target(
  'cargo-build',
  build_by_default: true,
  build_always_stale: true,
  output: meson.project_name(),
  console: true,
  install: true,
  install_dir: get_option('bindir'),
  command: [
    find_program('sh'), '-c',
    'set -eu; out="$1"; src="$2"; shift 2; "$@"; cp "$src" "$out"',
    'cargo-build',
    '@OUTPUT@',
    rust_binary,
    'env', cargo_env,
    cargo_bin, 'build', cargo_opt,
  ]
)
