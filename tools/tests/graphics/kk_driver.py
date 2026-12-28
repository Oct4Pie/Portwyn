"""Build and run small Vulkan programs on a KosmicKrisp driver folder."""
import argparse
import os
from pathlib import Path
import subprocess

HERE = Path(__file__).resolve().parent


def arguments(description):
    parser = argparse.ArgumentParser(description=description)
    parser.add_argument("--driver", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--vulkan-include", type=Path, default=Path("/opt/homebrew/include"))
    return parser


def prepare(args, name, shaders):
    """Compiles name.c and {output name: (source, *flags)}; returns the program."""
    driver, output = args.driver.resolve(), args.output.resolve()
    output.mkdir(parents=True, exist_ok=False)
    for shader, (source, *flags) in shaders.items():
        subprocess.run(["glslangValidator", "-V", "--target-env", "vulkan1.3", *flags,
                        str(HERE / source), "-o", str(output / f"{shader}.spv")],
                       check=True, stdout=subprocess.DEVNULL)
    program = output / name
    subprocess.run(["clang", "-O1", "-arch", "arm64", "-I", str(args.vulkan_include),
                    str(HERE / f"{name}.c"), str(driver / "loader/lib/libvulkan.1.dylib"),
                    "-o", str(program)], check=True)
    return program


def run(args, tag, command, timeout=300, **settings):
    """Runs on the given driver only, without shader caches. Returns the output."""
    driver = args.driver.resolve()
    library = driver / "lib/libvulkan_kosmickrisp.dylib"
    env = {k: v for k, v in os.environ.items()
           if not k.startswith(("DYLD_", "VK_", "MESA_", "PORTWYN_"))}
    env.update(DYLD_LIBRARY_PATH=f"{driver}/lib:{driver}/loader/lib", DYLD_PRINT_LIBRARIES="1",
               VK_DRIVER_FILES=str(driver / "icd.d/kosmickrisp_mesa_icd.aarch64.json"),
               PORTWYN_KK_MSC_DYLIB=str(driver / "lib/libmetalirconverter.dylib"),
               PORTWYN_KK_METAL_CACHE_DIR="0", MESA_SHADER_CACHE_DISABLE="true", **settings)
    log = args.output.resolve() / f"{tag}.log"
    with log.open("w") as f:
        result = subprocess.run(list(map(str, command)), stdout=subprocess.PIPE, stderr=f,
                                text=True, timeout=timeout, env=env)
    assert str(library) in log.read_text(errors="replace"), f"{tag}: another driver was loaded"
    (args.output.resolve() / f"{tag}.txt").write_text(result.stdout)
    assert result.returncode == 0, f"{tag}: exit {result.returncode}\n{result.stdout}"
    return result.stdout
