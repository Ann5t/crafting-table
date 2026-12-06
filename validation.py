import base64
import hashlib
from uuid import UUID


class Problem(Exception):
    def __init__(self, status, message):
        super().__init__(message)
        self.status = status


def digest(value):
    return hashlib.sha256(value).hexdigest()


def uuid_text(value):
    try:
        return str(UUID(str(value)))
    except ValueError:
        raise Problem(400, "需要有效的记录编号。") from None


def bounded(value, limit, *, empty=False):
    if not isinstance(value, str) or len(value) > limit or (not empty and not value.strip()):
        raise Problem(400, "字段为空或长度超出限制。")
    return value.strip()


def unbase64(value, limit):
    if not isinstance(value, str) or len(value) > ((limit + 2) // 3) * 4:
        raise Problem(413, "文件超出开发版大小限制。")
    try:
        data = base64.b64decode(value, validate=True)
    except (ValueError, TypeError):
        raise Problem(400, "文件编码无效。") from None
    if len(data) > limit:
        raise Problem(413, "文件过大。")
    return data
