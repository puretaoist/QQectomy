/// L2 FFI 适配层：对接 `libecho_core.so` C ABI，零 codegen 依赖；
/// 同时提供内存态 [InMemoryEchoCoreClient] 供 `flutter test` 无原生库离线测试。
library;

import 'dart:convert';
import 'dart:ffi' as ffi;
import 'dart:io';

import 'package:ffi/ffi.dart';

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
    if (_poll == null) return const <Map<String, dynamic>>[];
    final raw = _takeString(_poll!());
    if (raw == '[]' || raw.isEmpty) return const <Map<String, dynamic>>[];
    final decoded = jsonDecode(raw) as List<dynamic>;
    return decoded
        .whereType<Map<String, dynamic>>()
        .toList(growable: false);
  }

  @override
  void shutdown() {
    _shutdown?.call();
  }
}

/// 内存态客户端：供 `flutter test` 或无原生 `.so` 预览使用。
class InMemoryEchoCoreClient implements EchoCoreClient {
  String _displayName = '我';
  String _activePk = '11' * 32;
  String _activeNpub = 'npub1qqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqtest';
  String _nostrProxy = '';
  bool _p2pEnabled = false;
  String? _appLockPin;
  final List<Map<String, dynamic>> _accounts = <Map<String, dynamic>>[
    <String, dynamic>{
      'pubkey_hex': '11' * 32,
      'npub': 'npub1qqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqtest',
      'display_name': '我',
      'local_note': '',
      'created_at': 1700000000,
      'last_used_at': 1700000000,
    },
  ];
  Map<String, dynamic> _emailConfig = <String, dynamic>{
    'enabled': false,
    'email': '',
    'auth_code': '',
    'imap_host': 'imap.qq.com',
    'imap_port': 993,
    'smtp_host': 'smtp.qq.com',
    'smtp_port': 465,
    'chat_folder': 'QQectomy',
    'last_uid': 0,
  };
  final List<Map<String, dynamic>> _relays = <Map<String, dynamic>>[
    <String, dynamic>{
      'url': 'wss://relay.damus.io',
      'enabled': true,
      'connected': true,
      'last_error': null,
    },
    <String, dynamic>{
      'url': 'wss://nos.lol',
      'enabled': true,
      'connected': true,
      'last_error': null,
    },
  ];
  final List<Map<String, dynamic>> _conversations = <Map<String, dynamic>>[];
  final Map<String, List<Map<String, dynamic>>> _messages =
      <String, List<Map<String, dynamic>>>{};
  int _seq = 0;

  @override
  Future<void> init(String dataDir) async {}

  @override
  Future<dynamic> command(String cmd, [Map<String, dynamic>? args]) async {
    final a = args ?? const <String, dynamic>{};
    switch (cmd) {
      case 'get_identity':
        return _currentIdentity();
      case 'export_nsec':
        if (a['confirm'] != true) {
          throw const EchoCoreException('导出私钥必须经过二次确认');
        }
        if (_appLockPin != null && a['pin'] != _appLockPin) {
          throw const EchoCoreException('应用锁 PIN 校验失败');
        }
        return <String, dynamic>{
          'nsec': 'nsec1qqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqtest',
          'npub': _activeNpub,
        };
      case 'list_accounts':
        return <String, dynamic>{
          'active_pubkey_hex': _activePk,
          'accounts': List<Map<String, dynamic>>.from(_accounts),
          'vault_mode': 'sandbox_encrypted_vault',
          'vault_hardware_backed': false,
          'vault_notice': '测试模式本地加密保险箱',
          'app_lock_enabled': _appLockPin != null,
        };
      case 'create_account':
        final n = ++_seq;
        final pk = n.toRadixString(16).padLeft(64, '2');
        final npub = 'npub1account$n${'q' * 40}';
        final dn = ((a['display_name'] as String?) ?? '').trim();
        final acc = <String, dynamic>{
          'pubkey_hex': pk,
          'npub': npub,
          'display_name': dn.isEmpty ? '新账号' : dn,
          'local_note': (a['local_note'] ?? '').toString(),
          'created_at': DateTime.now().millisecondsSinceEpoch ~/ 1000,
          'last_used_at': DateTime.now().millisecondsSinceEpoch ~/ 1000,
        };
        _accounts.add(acc);
        _activePk = pk;
        _activeNpub = npub;
        _displayName = acc['display_name'] as String;
        return _currentIdentity();
      case 'import_account':
      case 'import_nsec':
        final n = ++_seq;
        final pk = n.toRadixString(16).padLeft(64, '3');
        final npub = 'npub1import$n${'q' * 40}';
        final dn = ((a['display_name'] as String?) ?? '').trim();
        final acc = <String, dynamic>{
          'pubkey_hex': pk,
          'npub': npub,
          'display_name': dn.isEmpty ? '导入账号' : dn,
          'local_note': (a['local_note'] ?? '').toString(),
          'created_at': DateTime.now().millisecondsSinceEpoch ~/ 1000,
          'last_used_at': DateTime.now().millisecondsSinceEpoch ~/ 1000,
        };
        _accounts.add(acc);
        _activePk = pk;
        _activeNpub = npub;
        _displayName = acc['display_name'] as String;
        return _currentIdentity();
      case 'switch_account':
        final target = _accounts.firstWhere(
          (e) => e['pubkey_hex'] == a['pubkey_hex'],
          orElse: () => throw const EchoCoreException('目标账号不存在'),
        );
        _activePk = target['pubkey_hex'] as String;
        _activeNpub = target['npub'] as String;
        _displayName = target['display_name'] as String;
        return _currentIdentity();
      case 'update_account_note':
        final target = _accounts.firstWhere(
          (e) => e['pubkey_hex'] == a['pubkey_hex'],
          orElse: () => throw const EchoCoreException('目标账号不存在'),
        );
        target['local_note'] = (a['local_note'] ?? '').toString();
        return target;
      case 'delete_account':
        final pk = (a['pubkey_hex'] ?? '').toString();
        final confirm = (a['confirm_npub_prefix'] ?? '').toString();
        final target = _accounts.firstWhere(
          (e) => e['pubkey_hex'] == pk,
          orElse: () => throw const EchoCoreException('目标账号不存在'),
        );
        if (confirm.length < 12 ||
            !(target['npub'] as String).startsWith(confirm)) {
          throw const EchoCoreException('确认标识不匹配');
        }
        _accounts.removeWhere((e) => e['pubkey_hex'] == pk);
        if (_accounts.isNotEmpty) {
          _activePk = _accounts.first['pubkey_hex'] as String;
          _activeNpub = _accounts.first['npub'] as String;
          _displayName = _accounts.first['display_name'] as String;
        }
        return <String, dynamic>{
          'deleted': pk,
          'active_identity': _currentIdentity(),
        };
      case 'set_app_lock_pin':
        _appLockPin = (a['pin'] ?? '').toString();
        return <String, dynamic>{'app_lock_enabled': true};
      case 'clear_app_lock_pin':
        if (_appLockPin != null && a['current_pin'] != _appLockPin) {
          throw const EchoCoreException('应用锁 PIN 校验失败');
        }
        _appLockPin = null;
        return <String, dynamic>{'app_lock_enabled': false};
      case 'verify_app_lock_pin':
        return <String, dynamic>{
          'verified': _appLockPin == null || a['pin'] == _appLockPin,
        };
      case 'export_account_backup':
        return <String, dynamic>{
          'version': 1,
          'created_at': DateTime.now().millisecondsSinceEpoch ~/ 1000,
          'pubkey_hex': _activePk,
          'npub': _activeNpub,
          'display_name': _displayName,
          'message_count': _messages.values.fold<int>(0, (s, l) => s + l.length),
          'conversation_count': _conversations.length,
          'media_bytes': 0,
          'includes_media': (a['include_media'] as bool?) ?? true,
          'conflict_exists': false,
          'file_path': (a['out_path'] ?? '/tmp/test.qqebackup').toString(),
        };
      case 'preview_account_backup':
        return <String, dynamic>{
          'version': 1,
          'created_at': DateTime.now().millisecondsSinceEpoch ~/ 1000,
          'pubkey_hex': _activePk,
          'npub': _activeNpub,
          'display_name': _displayName,
          'message_count': 1,
          'conversation_count': 1,
          'media_bytes': 0,
          'includes_media': true,
          'conflict_exists': true,
          'file_path': (a['file_path'] ?? '').toString(),
        };
      case 'import_account_backup':
        return _currentIdentity();
      case 'set_display_name':
        _displayName = (a['name'] ?? '我').toString();
        for (final acc in _accounts) {
          if (acc['pubkey_hex'] == _activePk) {
            acc['display_name'] = _displayName;
          }
        }
        return <String, dynamic>{'display_name': _displayName};
      case 'list_conversations':
        return List<Map<String, dynamic>>.from(_conversations);
      case 'upsert_direct_chat':
        final pk = (a['npub_or_hex'] as String?)?.trim();
        final email = (a['email'] as String?)?.trim();
        final id = (pk != null && pk.isNotEmpty) ? 'dm:$pk' : 'mail:$email';
        final conv = <String, dynamic>{
          'id': id,
          'kind': 'direct',
          'title': ((a['name'] as String?) ?? '').isEmpty
              ? (email ?? pk ?? '联系人')
              : a['name'],
          'peer_pubkey': (pk != null && pk.isNotEmpty) ? pk : null,
          'peer_email': (email != null && email.isNotEmpty) ? email : null,
          'members': <String>[],
          'last_message': '',
          'last_time': DateTime.now().millisecondsSinceEpoch ~/ 1000,
          'unread_count': 0,
          'preferred_route': 'auto',
        };
        _conversations.removeWhere((c) => c['id'] == id);
        _conversations.insert(0, conv);
        return conv;
      case 'create_group_chat':
        final id = 'grp:${++_seq}';
        final conv = <String, dynamic>{
          'id': id,
          'kind': 'group',
          'title': a['title'] ?? '小群',
          'peer_pubkey': null,
          'peer_email': null,
          'members': a['members'] ?? <String>[],
          'last_message': '',
          'last_time': DateTime.now().millisecondsSinceEpoch ~/ 1000,
          'unread_count': 0,
          'preferred_route': 'auto',
        };
        _conversations.insert(0, conv);
        return conv;
      case 'set_route_preference':
        for (final c in _conversations) {
          if (c['id'] == a['conversation_id']) {
            c['preferred_route'] = a['route'];
          }
        }
        return a;
      case 'list_messages':
        return List<Map<String, dynamic>>.from(
          _messages[a['conversation_id']] ?? const <Map<String, dynamic>>[],
        );
      case 'search_messages':
        final q = (a['query'] ?? '').toString().toLowerCase();
        return _messages.values
            .expand((e) => e)
            .where((m) => (m['body'] ?? '').toString().toLowerCase().contains(q))
            .toList();
      case 'mark_read':
        for (final c in _conversations) {
          if (c['id'] == a['conversation_id']) c['unread_count'] = 0;
        }
        return <String, dynamic>{'ok': true};
      case 'send_message':
        final cid = a['conversation_id'].toString();
        final conv = _conversations.firstWhere((c) => c['id'] == cid);
        final hasAtt = a['attachment_path'] != null;
        final route = (a['route_override'] ?? conv['preferred_route'])
            .toString();
        final isEmail =
            route == 'force_email' || hasAtt || conv['peer_pubkey'] == null;
        final now = DateTime.now().millisecondsSinceEpoch ~/ 1000;
        final msg = <String, dynamic>{
          'id': 'm_${++_seq}',
          'conversation_id': cid,
          'sender_id': 'me',
          'sender_name': _displayName,
          'body': a['body'] ?? '',
          'transport': isEmail ? 'email' : 'nostr',
          'encrypted': !isEmail || conv['peer_pubkey'] != null,
          'outgoing': true,
          'status': 'sent',
          'created_at': now,
          'attachment_name': a['attachment_name'],
          'attachment_path': a['attachment_path'],
          'attachment_size': hasAtt ? 1024 : 0,
          'error': null,
        };
        (_messages[cid] ??= <Map<String, dynamic>>[]).add(msg);
        conv['last_message'] = msg['body'];
        conv['last_time'] = now;
        return msg;
      case 'list_relays':
        return List<Map<String, dynamic>>.from(_relays);
      case 'add_relay':
        _relays.add(<String, dynamic>{
          'url': a['url'],
          'enabled': true,
          'connected': true,
          'last_error': null,
        });
        return <String, dynamic>{'url': a['url']};
      case 'remove_relay':
        _relays.removeWhere((r) => r['url'] == a['url']);
        return <String, dynamic>{'url': a['url']};
      case 'toggle_relay':
        for (final r in _relays) {
          if (r['url'] == a['url']) r['enabled'] = a['enabled'];
        }
        return a;
      case 'get_nostr_proxy':
        return <String, dynamic>{'proxy': _nostrProxy};
      case 'set_nostr_proxy':
        _nostrProxy = (a['proxy'] ?? '').toString();
        return <String, dynamic>{'proxy': _nostrProxy};
      case 'get_p2p_status':
        return _buildP2pStatus();
      case 'set_p2p_enabled':
        _p2pEnabled = (a['enabled'] as bool?) ?? false;
        return _buildP2pStatus();
      case 'connect_p2p_peer':
        if (!_p2pEnabled) {
          throw const EchoCoreException('请先在设置中开启 P2P 直连');
        }
        if (_nostrProxy.trim().isNotEmpty) {
          throw const EchoCoreException('已配置代理且不支持 UDP 转发，已禁止 P2P 直连');
        }
        return <String, dynamic>{'started': true};
      case 'cancel_p2p_transfer':
        return <String, dynamic>{'ok': true};
      case 'reconnect_relays':
        return <String, dynamic>{'restarted': true};
      case 'reset_default_relays':
        return <String, dynamic>{'relays': _relays.map((e) => e['url']).toList()};
      case 'get_email_config':
        return Map<String, dynamic>.from(_emailConfig);
      case 'save_email_config':
        _emailConfig = Map<String, dynamic>.from(
          a['config'] as Map<String, dynamic>,
        );
        return _emailConfig;
      case 'sync_email_now':
        return <String, dynamic>{'started': true};
      case 'get_storage_stats':
        return <String, dynamic>{
          'db_bytes': 32768,
          'media_bytes': 0,
          'media_quota_bytes': 128 * 1024 * 1024,
          'message_count': _messages.values.fold<int>(0, (s, l) => s + l.length),
          'conversation_count': _conversations.length,
        };
      case 'set_media_quota_mb':
        return a;
      case 'clear_media_cache':
        return <String, dynamic>{'cleared': true};
      default:
        throw EchoCoreException('未知命令: $cmd');
    }
  }

  Map<String, dynamic> _currentIdentity() => <String, dynamic>{
    'pubkey_hex': _activePk,
    'npub': _activeNpub,
    'display_name': _displayName,
    'local_note': '',
    'account_dir': '/tmp/echo_test/accounts/$_activePk',
    'vault_mode': 'sandbox_encrypted_vault',
    'vault_notice': '测试模式本地加密保险箱',
    'app_lock_enabled': _appLockPin != null,
  };

  Map<String, dynamic> _buildP2pStatus() {
    final blocked = _nostrProxy.trim().isNotEmpty;
    return <String, dynamic>{
      'enabled': _p2pEnabled,
      'blocked_by_proxy': blocked,
      'block_reason': blocked
          ? '已配置代理且不支持 UDP 转发，已自动禁止 P2P 直连以防 IP 泄露'
          : null,
      'local_candidates': _p2pEnabled && !blocked
          ? <String>['127.0.0.1:45678']
          : <String>[],
      'public_candidate': null,
      'active_peers': <Map<String, dynamic>>[],
    };
  }

  @override
  Future<List<Map<String, dynamic>>> pollEvents() async =>
      const <Map<String, dynamic>>[];

  @override
  void shutdown() {}
}
