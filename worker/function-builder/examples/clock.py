# Clock probe: every customary "now" call, as milliseconds since 1970 (UTC).
import datetime
import io
import struct
import time
import zoneinfo

EARLY = time.time()  # Read while the component is built: no time may be kept.


# A UTC zone built from data: zoneinfo must work beside the current time.
ZONE = zoneinfo.ZoneInfo.from_file(io.BytesIO(
    b'TZif' + bytes(16) + struct.pack('>6l', 0, 0, 0, 0, 1, 4) + bytes(6) + b'UTC\0'))


def _millis(value):
    return int(value.replace(tzinfo=datetime.timezone.utc).timestamp() * 1000)


def main(params):
    dates = [int(time.time() * 1000), time.time_ns() // 1_000_000,
             int(datetime.datetime.now(datetime.timezone.utc).timestamp() * 1000),
             # Local readings taken as UTC: the local time zone is UTC.
             _millis(datetime.datetime.now()), _millis(datetime.datetime.today()),
             int(time.mktime(time.localtime()) * 1000),
             int(datetime.datetime.now(ZONE).timestamp() * 1000)]
    start = time.monotonic_ns()
    print('tick')  # The test's host takes 30 ms to accept this line.
    steady = [0]
    for _ in range(10):
        steady += [(time.monotonic_ns() - start) / 1e6, (time.perf_counter_ns() - start) / 1e6]
    return {'dates': dates, 'steady': steady, 'early': int(EARLY * 1000)}
