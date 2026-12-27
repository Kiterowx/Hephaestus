import argparse
import collections
import hashlib
import io
import math
from pathlib import Path
import pickle
import struct
import zipfile

from onnx import TensorProto as T, helper as h

CHECKSUM = "5b84f37e8d444c8cb30c79d77f613a41c05868ff9c9ac6c7049c00aefae115aa"
BANDS = [2] * 24 + [4] * 12 + [12] * 8 + [24] * 8 + [48] * 8 + [128, 129]
WIDTHS = [4 * n for n in BANDS]


def tensor(storage, offset, shape, stride, *unused):
    for dim in reversed(range(len(shape))):
        assert stride[dim] == math.prod(shape[dim + 1:])
    return storage, offset, shape


class Metadata(pickle.Unpickler):
    def find_class(self, module, name):
        return {
            ("collections", "OrderedDict"): collections.OrderedDict,
            ("torch._utils", "_rebuild_tensor_v2"): tensor,
            ("torch", "FloatStorage"): "float",
        }[module, name]

    def persistent_load(self, ref):
        assert ref[:2] == ("storage", "float")
        return ref[2]


def read_ranges(path):
    with path.open("rb") as source:
        if hashlib.file_digest(source, "sha256").hexdigest() != CHECKSUM:
            raise ValueError("Expected the Hephaestus BS-RoFormer checkpoint (12.9755)")
        source.seek(0)
        with zipfile.ZipFile(source) as archive:
            prefix = archive.namelist()[0].split("/")[0]
            assert archive.read(prefix + "/byteorder") == b"little"
            data = Metadata(io.BytesIO(archive.read(prefix + "/data.pkl"))).load()
            assert len(data) == 699
            for name, (key, offset, shape) in data.items():
                info = archive.getinfo(f"{prefix}/data/{key}")
                assert info.compress_type == zipfile.ZIP_STORED
                source.seek(info.header_offset + 26)
                names, extra = struct.unpack("<HH", source.read(4))
                start = source.tell() + names + extra + offset * 4
                length = 4 * math.prod(shape)
                assert offset * 4 + length <= info.file_size
                yield name, (shape, start, length)


class Graph:
    def __init__(self, ranges):
        self.ranges = ranges
        self.initializers = {}
        self.constants = {}
        self.nodes = []
        self.serial = 0

    def weight(self, key):
        if key not in self.initializers:
            shape, offset, size = self.ranges[key]
            init = T(name=key, data_type=T.FLOAT, dims=shape, data_location=T.EXTERNAL)
            for k, value in [("location", "bs-roformer.ckpt"), ("offset", offset), ("length", size)]:
                init.external_data.add(key=k, value=str(value))
            self.initializers[key] = init
        return key

    def const(self, values, dtype=T.INT64):
        dims = [len(values)] if isinstance(values, list) else []
        data = values if dims else [values]
        key = dtype, tuple(dims), tuple(data)
        if key not in self.constants:
            name = f"const{len(self.constants)}"
            self.initializers[name] = h.make_tensor(name, dtype, dims, data)
            self.constants[key] = name
        return self.constants[key]

    def op(self, op, *args, count=1, **attrs):
        self.serial += 1
        outputs = [f"v{self.serial}_{i}" for i in range(count)]
        self.nodes.append(h.make_node(op, args, outputs, **attrs))
        return outputs if count != 1 else outputs[0]

    def linear(self, x, prefix):
        keys = [self.weight(prefix + ".weight")]
        if prefix + ".bias" in self.ranges:
            keys.append(self.weight(prefix + ".bias"))
        return self.op("Gemm", x, *keys, transB=1)

    def norm(self, x, prefix):
        gamma = self.weight(prefix + ".gamma")
        scale = self.const(math.sqrt(self.ranges[gamma][0][0]), T.FLOAT)
        norm = self.op("ReduceL2", x, self.const([-1]), keepdims=1)
        denom = self.op("Max", norm, self.const(1e-12, T.FLOAT))
        return self.op("Mul", self.op("Mul", self.op("Div", x, denom), scale), gamma)

    def angles(self, axis):
        n = self.const(62) if axis else self.op("Gather", self.op("Shape", "stft"), self.const(0))
        positions = self.op("Range", self.const(0), n, self.const(1))
        positions = self.op("Unsqueeze", self.op("Cast", positions, to=T.FLOAT), self.const([1]))
        name = f"layers.0.{axis}.layers.0.0.rotary_embed.freqs"
        for layer in range(1, 12):
            assert self.ranges[name] == self.ranges[name.replace("layers.0.", f"layers.{layer}.", 1)]
        angles = self.op("Mul", positions, self.weight(name))
        angles = self.op("Gather", angles, self.const([i // 2 for i in range(64)]), axis=1)
        return self.op("Cos", angles), self.op("Sin", angles)

    def rotate(self, x, angles):
        cos, sin = angles
        paired = self.op("Gather", x, self.const([i ^ 1 for i in range(64)]), axis=-1)
        rotated = self.op("Mul", paired, self.const([-1.0, 1.0] * 32, T.FLOAT))
        return self.op("Add", self.op("Mul", x, cos), self.op("Mul", rotated, sin))

    def block(self, x, layer, axis, angles):
        prefix = f"layers.{layer}.{axis}.layers.0."
        shape = [2, -1] if axis == 0 else [8, 62]
        x = self.op("Transpose", x, perm=[1, 0, 2])
        if axis:
            length = self.op("Shape", x, start=0, end=1)
            extra = self.op("Mod", self.op("Neg", length), self.const([8]))
            pads = self.op("Concat", self.const([0, 0, 0]), extra, self.const([0, 0]), axis=0)
            x = self.op("Pad", x, pads)
        grouped = self.op("Reshape", x, self.const([31, 2, -1, 512] if not axis else [-1, 8, 62, 512]))
        inner = len(self.nodes)
        input_name = f"part_{layer}_{axis}"
        x = self.op("Reshape", input_name, self.const([-1, 512]))
        norm = self.norm(x, prefix + "0.norm")
        combined = self.linear(norm, prefix + "0.to_qkv")
        combined = self.op("Reshape", combined, self.const(shape + [3, 8, 64]))
        combined = self.op("Transpose", combined, perm=[2, 0, 3, 1, 4])
        q, k, v = [self.op("Gather", combined, self.const(i)) for i in range(3)]
        q, k = self.rotate(q, angles), self.rotate(k, angles)
        k = self.op("Transpose", k, perm=[0, 1, 3, 2])
        scores = self.op("Mul", self.op("MatMul", q, k), self.const(0.125, T.FLOAT))
        attended = self.op("MatMul", self.op("Softmax", scores, axis=-1), v)
        gates = self.op("Sigmoid", self.linear(norm, prefix + "0.to_gates"))
        gates = self.op("Reshape", gates, self.const(shape + [8, 1]))
        attended = self.op("Transpose", attended, perm=[0, 2, 1, 3])
        gated = self.op("Reshape", self.op("Mul", attended, gates), self.const([-1, 512]))
        x = self.op("Add", x, self.linear(gated, prefix + "0.to_out.0"))
        hidden = self.op("Gelu", self.linear(self.norm(x, prefix + "1.net.0"), prefix + "1.net.1"))
        x = self.op("Add", x, self.linear(hidden, prefix + "1.net.4"))
        y = self.op("Reshape", x, self.const(shape + [512]))
        dims = [2, "frames", 512] if not axis else [8, 62, 512]
        info = lambda name: h.make_tensor_value_info(name, T.FLOAT, dims)
        body = h.make_graph(self.nodes[inner:], f"attention_{layer}_{axis}",
                            [info(input_name)], [info(y)])
        del self.nodes[inner:]
        y = self.op("Scan", grouped, num_scan_inputs=1, body=body)
        y = self.op("Reshape", y, self.const([62, -1, 512] if not axis else [-1, 62, 512]))
        if axis:
            y = self.op("Slice", y, self.const([0]), length)
        return y

    def model(self):
        parts = self.op("Split", "stft", self.const(WIDTHS), axis=1, count=len(BANDS))
        channels = []
        for i, part in enumerate(parts):
            prefix = f"band_split.to_features.{i}."
            channels.append(self.linear(self.norm(part, prefix + "0"), prefix + "1"))
        x = self.op("Concat", *channels, axis=1)
        x = self.op("Reshape", x, self.const([-1, 62, 512]))
        angles = self.angles(0), self.angles(1)
        for layer in range(12):
            for axis in (0, 1):
                x = self.block(x, layer, axis, angles[axis])
        x = self.norm(x, "final_norm")
        masks = []
        for i, width in enumerate(WIDTHS):
            prefix = f"mask_estimators.0.to_freqs.{i}.0."
            band = self.op("Gather", x, self.const(i), axis=1)
            hidden = self.op("Tanh", self.linear(band, prefix + "0"))
            output = self.linear(hidden, prefix + "2")
            value, gate = self.op("Split", output, self.const([width, width]), axis=1, count=2)
            masks.append(self.op("Mul", value, self.op("Sigmoid", gate)))
        self.nodes.append(h.make_node("Concat", masks, ["mask"], axis=1))
        info = lambda name: h.make_tensor_value_info(name, T.FLOAT, ["frames", sum(WIDTHS)])
        graph = h.make_graph(self.nodes, "BS-RoFormer", [info("stft")], [info("mask")],
                             initializer=list(self.initializers.values()))
        return h.make_model(graph, opset_imports=[h.make_opsetid("", 20)], ir_version=9)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description="Build the BS-RoFormer graph with Python 3.11+ and ONNX 1.20.1.")
    parser.add_argument("checkpoint", type=Path)
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    graph = Graph(dict(read_ranges(args.checkpoint))).model()
    args.output.write_bytes(graph.SerializeToString(deterministic=True))
