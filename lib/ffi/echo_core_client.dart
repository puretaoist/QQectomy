/// L2 FFI 适配层：对接 `libecho_core.so` C ABI，零 codegen 依赖；
/// 同时提供内存态 [InMemoryEchoCoreClient] 供 `flutter test` 无原生库离线测试。
library;

import 'dart:async';
import 'dart:convert';
import 'dart:ffi' as ffi;
import 'dart:io';
import 'dart:isolate';

import 'package:ffi/ffi.dart';

import 'cmd.dart';

typedef _InitNative = ffi.Pointer<Utf8> Function(ffi.Pointer<Utf8>);
typedef _InitDart = ffi.Pointer<Utf8> Function(ffi.Pointer<Utf8>);

typedef _CmdNative = ffi.Pointer<Utf8> Function(ffi.Pointer<Utf8>);
typedef _CmdDart = ffi.Pointer<Utf8> Function(ffi.Pointer<Utf8>);

typedef _PollNative = ffi.Pointer<Utf8> Function();
typedef _PollDart = ffi.Pointer<Utf8> Function();

typedef _FreeNative = ffi.Void Function(ffi.Pointer<Utf8>);
typedef _FreeDart = void Function(ffi.Pointer<Utf8>);

typedef _ShutdownNative = ffi.Void Function();
typedef _ShutdownDart = void Function();

class EchoCoreException implements Exception {
  final String message;
  const EchoCoreException(this.message);

  @override
  String toString() => message;
}

/// Rust 核心通信抽象契约。
abstract interface class EchoCoreClient {
  Future<void> init(String dataDir);
  Future<dynamic> command(String cmd, [Map<String, dynamic>? args]);
  Future<List<Map<String, dynamic>>> pollEvents();
  void shutdown();
}

/// 真实 `dart:ffi` 动态库实现（Android 打包于 `jniLibs/arm64-v8a/libecho_core.so`）。
class NativeEchoCoreClient implements EchoCoreClient {
  ffi.DynamicLibrary? _lib;
  _InitDart? _init;
  _CmdDart? _cmd;
  _PollDart? _poll;
  _FreeDart? _free;
  _ShutdownDart? _shutdown;
  Future<void>? _mediaWork;
  bool _closed = false;

  void _ensureLoaded() {
    if (_lib != null) return;
    final libName = Platform.isAndroid || Platform.isLinux
        ? 'libqqectomy_core.so'
        : Platform.isMacOS
            ? 'libqqectomy_core.dylib'
            : 'qqectomy_core.dll';
    final lib = ffi.DynamicLibrary.open(libName);
    _lib = lib;
    _init = lib.lookupFunction<_InitNative, _InitDart>('echo_init');
    _cmd = lib.lookupFunction<_CmdNative, _CmdDart>('echo_command');
    _poll = lib.lookupFunction<_PollNative, _PollDart>('echo_poll_events');
    _free = lib.lookupFunction<_FreeNative, _FreeDart>('echo_free_str');
    _shutdown = lib.lookupFunction<_ShutdownNative, _ShutdownDart>(
      'echo_shutdown',
    );
  }

  String _takeString(ffi.Pointer<Utf8> ptr) {
    try {
      return ptr.toDartString();
    } finally {
      _free?.call(ptr);
    }
  }

  @override
  Future<void> init(String dataDir) async {
    _ensureLoaded();
    final pDir = dataDir.toNativeUtf8();
    try {
      final raw = _takeString(_init!(pDir));
      final map = jsonDecode(raw) as Map<String, dynamic>;
      if (map['ok'] != true) {
        throw EchoCoreException((map['error'] ?? '初始化失败').toString());
      }
    } finally {
      malloc.free(pDir);
    }
  }

  @override
  Future<dynamic> command(String cmd, [Map<String, dynamic>? args]) async {
    // 同一个原生引擎有全局锁。媒体命令在后台执行，其余命令异步排队。
    while (_mediaWork != null) {
      await _mediaWork;
    }
    if (_closed) throw const EchoCoreException('内核已关闭');
    if (cmd == Cmd.saveSticker ||
        cmd == Cmd.listStickers ||
        cmd == Cmd.retryMessage ||
        (cmd == Cmd.sendMessage && args?['attachment_path'] != null)) {
      final done = Completer<void>();
      _mediaWork = done.future;
      try {
        return await _backgroundCommand(cmd, args);
      } finally {
        _mediaWork = null;
        done.complete();
      }
    }
    return _commandSync(cmd, args);
  }

  static Future<dynamic> _backgroundCommand(String cmd, CoreArgs? args) =>
      Isolate.run(() => NativeEchoCoreClient()._commandSync(cmd, args));

  dynamic _commandSync(String cmd, CoreArgs? args) {
    _ensureLoaded();
    final payload = <String, dynamic>{'cmd': cmd, ...?args};
    final pCmd = jsonEncode(payload).toNativeUtf8();
    try {
      final raw = _takeString(_cmd!(pCmd));
      final map = jsonDecode(raw) as Map<String, dynamic>;
      if (map['ok'] != true) {
        throw EchoCoreException((map['error'] ?? '命令执行失败').toString());
      }
      return map['data'];
    } finally {
      malloc.free(pCmd);
    }
  }

  @override
  Future<List<Map<String, dynamic>>> pollEvents() async {
    if (_closed || _poll == null || _mediaWork != null) {
      return const <Map<String, dynamic>>[];
    }
    final raw = _takeString(_poll!());
    if (raw == '[]' || raw.isEmpty) return const <Map<String, dynamic>>[];
    final decoded = jsonDecode(raw) as List<dynamic>;
    return decoded
        .whereType<Map<String, dynamic>>()
        .toList(growable: false);
  }

  @override
  void shutdown() {
    _closed = true;
    _shutdown?.call();
  }
}

typedef CoreArgs = Map<String, dynamic>;
typedef CoreHandler = FutureOr<dynamic> Function(CoreArgs args);

/// 仅模拟命令与事件边界，实际业务规则由 Rust 测试覆盖。
class InMemoryEchoCoreClient implements EchoCoreClient {
  final handlers = <String, CoreHandler>{};
  final calls = <({String cmd, CoreArgs args})>[];
  final events = <CoreArgs>[];

  @override
  Future<void> init(String dataDir) async {}

  @override
  Future<dynamic> command(String cmd, [CoreArgs? args]) async {
    final params = args ?? <String, dynamic>{};
    calls.add((cmd: cmd, args: Map.unmodifiable(params)));
    final handler = handlers[cmd];
    if (handler == null) throw EchoCoreException('缺少测试响应 $cmd');
    return handler(params);
  }

  @override
  Future<List<CoreArgs>> pollEvents() async {
    final pending = events.toList();
    events.clear();
    return pending;
  }

  @override
  void shutdown() {}
}
