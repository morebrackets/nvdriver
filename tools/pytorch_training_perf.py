#!/usr/bin/env python3
"""Measure synthetic PyTorch training with and without deferred DDP reductions."""
from __future__ import annotations

import argparse
from contextlib import nullcontext
from datetime import timedelta
from functools import partial
import json
import math
import os
import time


def train_update(model, optimizer, batches, loss_sum, *, sync_each=False, autocast=nullcontext,
                 scaler=None, loss_normalizer=None):
    """Accumulate one optimizer update from a finite iterable of (input, target) batches.

    Keep this update's batches so the loss sum is normalized over the targets
    used for backpropagation. DDP ranks must use the same number of
    microbatches. The default normalizer requires equal target counts across
    ranks. For masked labels, pass the valid count as a host scalar. In DDP,
    pass the global valid count divided by world size on every rank.
    """
    batches = tuple(batches)
    sizes = [target.numel() for _, target in batches]
    if not sizes or not min(sizes):
        raise ValueError("an update requires nonempty microbatches")
    normalizer = sum(sizes) if loss_normalizer is None else loss_normalizer
    if not math.isfinite(normalizer) or normalizer <= 0:
        raise ValueError("loss normalization must be finite and positive")
    optimizer.zero_grad(set_to_none=True)
    no_sync = getattr(model, "no_sync", nullcontext) if not sync_each else nullcontext
    losses = []
    for index, (inputs, target) in enumerate(batches):
        with (no_sync() if index + 1 < len(batches) else nullcontext()):
            with autocast():
                loss = loss_sum(model(inputs), target) / normalizer
            if scaler is None:
                loss.backward()
            else:
                scaler.scale(loss).backward()
        losses.append(loss.detach())
    if scaler is None:
        optimizer.step()
    else:
        scaler.step(optimizer)
        scaler.update()
    return losses


def benchmark(torch, dist, args, device, rank, world_size, sync_each):
    torch.manual_seed(42)
    model = torch.nn.TransformerEncoderLayer(
        d_model=args.width, nhead=4, dim_feedforward=4 * args.width,
        batch_first=True, dropout=0.0, norm_first=True,
    ).to(device)
    if world_size > 1:
        device_ids = [device.index] if device.type == "cuda" else None
        model = torch.nn.parallel.DistributedDataParallel(
            model, device_ids=device_ids, gradient_as_bucket_view=True,
        )
    optimizer = torch.optim.AdamW(model.parameters(), lr=1e-3, fused=args.fused_adamw or None)
    autocast = partial(torch.autocast, "cuda", dtype=torch.float16) if args.fp16 else nullcontext
    # Avoid scale growth during the short benchmark, so an overflow during
    # measurement is visible from a scale decrease without per-step host reads.
    scaler = (torch.amp.GradScaler("cuda", init_scale=1024, growth_interval=args.warmup + args.steps + 1)
              if args.fp16 else None)
    generator = torch.Generator().manual_seed(1000 + rank)
    shape = (args.batch, args.sequence, args.width)
    batches = tuple(
        (torch.randn(shape, generator=generator).to(device), torch.randn(shape, generator=generator).to(device))
        for _ in range(args.accumulate)
    )
    loss_sum = partial(torch.nn.functional.mse_loss, reduction="sum")
    update = partial(train_update, model, optimizer, batches, loss_sum,
                     sync_each=sync_each, autocast=autocast, scaler=scaler)
    for _ in range(args.warmup):
        update()
    if device.type == "cuda":
        torch.cuda.synchronize(device)
        torch.cuda.reset_peak_memory_stats(device)
    scale_before = scaler.get_scale() if scaler is not None else None
    if world_size > 1:
        dist.barrier()
    started = time.perf_counter()
    for _ in range(args.steps):
        losses = update()
    if device.type == "cuda":
        torch.cuda.synchronize(device)
    elapsed = time.perf_counter() - started
    peak_bytes = torch.cuda.max_memory_allocated(device) if device.type == "cuda" else 0
    scale_after = scaler.get_scale() if scaler is not None else None
    loss = float(torch.stack(losses).sum().item())
    amp_overflow = scaler is not None and scale_after < scale_before
    valid = math.isfinite(loss) and not amp_overflow
    if world_size > 1:
        slowest = torch.tensor([elapsed], device=device, dtype=torch.float64)
        dist.all_reduce(slowest, op=dist.ReduceOp.MAX)
        elapsed = slowest.item()
        totals = torch.tensor([loss if math.isfinite(loss) else 0, int(valid), int(amp_overflow)],
                              device=device, dtype=torch.float64)
        dist.all_reduce(totals)
        loss = totals[0].item() / world_size
        valid = totals[1].item() == world_size
        amp_overflow = totals[2].item() > 0
        memory = torch.tensor([peak_bytes], device=device, dtype=torch.int64)
        dist.all_reduce(memory, op=dist.ReduceOp.MAX)
        peak_bytes = memory.item()

    tokens = world_size * args.batch * args.sequence * args.accumulate * args.steps
    return {
        "passed": valid, "sync": "each" if sync_each else "update",
        "optimizer_attempts": args.steps, "tokens_per_second": round(tokens / elapsed, 2),
        "ddp_sync_backward_passes": (args.steps * (args.accumulate if sync_each else 1)
                                     if world_size > 1 else 0),
        "ms_per_update": round(elapsed * 1000 / args.steps, 3),
        "last_loss": loss if valid else None, "amp_overflow": amp_overflow,
        "peak_cuda_bytes": peak_bytes if device.type == "cuda" else None,
    }


def positive(value):
    count = int(value)
    if count <= 0:
        raise argparse.ArgumentTypeError("expected a positive integer")
    return count


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--device", choices=("cpu", "cuda"), default="cpu")
    parser.add_argument("--sync", choices=("each", "update", "both"),
                        help="default: both for DDP, update for single-process training")
    parser.add_argument("--batch", type=positive, default=4, help="examples per rank and microbatch")
    parser.add_argument("--sequence", type=positive, default=128)
    parser.add_argument("--width", type=positive, default=128)
    parser.add_argument("--accumulate", type=positive, default=4, help="microbatches per optimizer update")
    parser.add_argument("--warmup", type=positive, default=3)
    parser.add_argument("--steps", type=positive, default=10)
    parser.add_argument("--cpu-threads", type=positive, default=1)
    parser.add_argument("--fp16", action="store_true", help="use CUDA autocast and gradient scaling")
    parser.add_argument("--fused-adamw", action="store_true")
    args = parser.parse_args(argv)
    if args.width % 4:
        parser.error("--width must be divisible by four attention heads")
    if args.fp16 and args.device != "cuda":
        parser.error("--fp16 requires CUDA")
    try:
        import torch
        import torch.distributed as dist
    except ImportError as error:
        parser.error(f"PyTorch is required for the training benchmark: {error}")

    torch.set_num_threads(args.cpu_threads)
    world_size = int(os.environ.get("WORLD_SIZE", "1"))
    rank = int(os.environ.get("RANK", "0"))
    local_rank = int(os.environ.get("LOCAL_RANK", "0"))
    if not 0 <= rank < world_size or local_rank < 0:
        parser.error("invalid rank or world size")
    device = torch.device("cpu")
    if args.device == "cuda":
        if not 0 <= local_rank < torch.cuda.device_count():
            parser.error(f"CUDA device {local_rank} is unavailable")
        device = torch.device("cuda", local_rank)
        torch.cuda.set_device(device)
    if world_size > 1:
        dist.init_process_group("nccl" if args.device == "cuda" else "gloo", timeout=timedelta(seconds=90))
    try:
        sync = args.sync or ("both" if world_size > 1 else "update")
        modes = (True, False) if sync == "both" else (sync == "each",)
        results = [benchmark(torch, dist, args, device, rank, world_size, sync_each) for sync_each in modes]
        passed = all(result["passed"] for result in results)
        if rank == 0:
            print(json.dumps({"passed": passed, "device": args.device, "ranks": world_size,
                              "precision": "fp16" if args.fp16 else "fp32",
                              "fused_adamw": args.fused_adamw,
                              "tokens_per_update": world_size * args.batch * args.sequence * args.accumulate,
                              "results": results}))
        return 0 if passed else 1
    finally:
        if world_size > 1:
            dist.destroy_process_group()


if __name__ == "__main__":
    raise SystemExit(main())
