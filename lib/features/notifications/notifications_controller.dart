/// 跨平台系统通知控制器（对标 Telegram `NotificationsController`，零外部依赖）：
/// - Android：`NotificationsController.kt` 原生 `NotificationChannel` + `POST_NOTIFICATIONS`
/// - Windows：`NotificationBridge` 原生 Win32 `Shell_NotifyIconW` 托盘气泡通知
/// - 仅在未静音、未归档、未锁屏且当前未在查看该会话时触发（避免与前台横幅重复打扰）
library;

import 'dart:async';
import 'dart:io';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import '../../api/echo_controller.dart';
import '../../api/echo_models.dart';

class SystemNotificationService {
  SystemNotificationService._();

  static const MethodChannel channel = MethodChannel(
    'com.qqectomy.app/notifications',
  );

  static bool get isSupported => Platform.isAndroid || Platform.isWindows;

  static Future<bool> requestPermission() async {
    if (!isSupported) return false;
    try {
      final ok = await channel.invokeMethod<bool>('requestPermission');
      return ok ?? false;
    } on MissingPluginException {
      return false;
    } on PlatformException {
      return false;
    }
  }

  static Future<String?> consumeInitialConversation() async {
    if (!isSupported) return null;
    try {
      final cid = await channel.invokeMethod<String>(
        'consumeInitialConversation',
      );
      return (cid == null || cid.isEmpty) ? null : cid;
    } on MissingPluginException {
      return null;
    } on PlatformException {
      return null;
    }
  }

  static Future<bool> show({
    required String title,
    required String body,
    required String conversationId,
  }) async {
    if (!isSupported) return false;
    try {
      final ok = await channel.invokeMethod<bool>('show', <String, String>{
        'title': title,
        'body': body,
        'conversationId': conversationId,
      });
      return ok ?? false;
    } on MissingPluginException {
      return false;
    } on PlatformException {
      return false;
    }
  }

  static Future<void> cancelConversation(String conversationId) async {
    if (!isSupported || conversationId.isEmpty) return;
    try {
      await channel.invokeMethod<void>('cancelConversation', <String, String>{
        'conversationId': conversationId,
      });
    } on Object {
      // 忽略测试环境或不支持平台
    }
  }

  static Future<void> cancelAll() async {
    if (!isSupported) return;
    try {
      await channel.invokeMethod<void>('cancelAll');
    } on Object {
      // 忽略测试环境或不支持平台
    }
  }
}

/// 纯逻辑判定：是否应该为入站消息弹出系统通知。
bool shouldShowSystemNotification({
  required bool enabled,
  required bool inAppBannerEnabled,
  required bool appLocked,
  required AppLifecycleState lifecycle,
  required EchoMessage message,
  required String? activeConversationId,
  required EchoConversation? conversation,
}) {
  if (!enabled || appLocked || message.outgoing) return false;
  if (conversation != null && (conversation.muted || conversation.archived)) {
    return false;
  }
  final inForeground = lifecycle == AppLifecycleState.resumed;
  if (inForeground) {
    if (message.conversationId == activeConversationId) return false;
    // 前台且已开启应用内横幅时，交由顶部悬浮横幅提醒，避免双重打扰
    if (inAppBannerEnabled) return false;
  }
  return true;
}

/// 挂在 HomeShell 里的无界面通知监听器：负责触发系统通知与响应通知点击跳转。
class SystemNotificationBridge extends StatefulWidget {
  const SystemNotificationBridge({
    super.key,
    required this.ctrl,
    required this.enabled,
    required this.inAppBannerEnabled,
    required this.activeConversationId,
    required this.onOpenConversation,
  });

  final EchoController ctrl;
  final bool enabled;
  final bool inAppBannerEnabled;
  final String? activeConversationId;
  final ValueChanged<String> onOpenConversation;

  @override
  State<SystemNotificationBridge> createState() =>
      _SystemNotificationBridgeState();
}

class _SystemNotificationBridgeState extends State<SystemNotificationBridge>
    with WidgetsBindingObserver {
  StreamSubscription<EchoMessage>? _sub;
  AppLifecycleState _lifecycle = AppLifecycleState.resumed;
  bool _permissionAsked = false;

  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addObserver(this);
    _lifecycle =
        WidgetsBinding.instance.lifecycleState ?? AppLifecycleState.resumed;
    _sub = widget.ctrl.incomingMessages.listen(_onIncoming);
    _attachMethodHandler();
    if (widget.enabled) {
      WidgetsBinding.instance.addPostFrameCallback((_) {
        if (mounted && widget.enabled) _maybeRequestPermission();
      });
    }
    unawaited(_consumeInitialTap());
  }

  void _attachMethodHandler() {
    if (!SystemNotificationService.isSupported) return;
    SystemNotificationService.channel.setMethodCallHandler((call) async {
      if (call.method == 'openConversation' && call.arguments is String) {
        final cid = (call.arguments as String).trim();
        if (cid.isNotEmpty && mounted) {
          widget.onOpenConversation(cid);
        }
      }
    });
  }

  Future<void> _consumeInitialTap() async {
    final cid = await SystemNotificationService.consumeInitialConversation();
    if (cid != null && mounted) {
      WidgetsBinding.instance.addPostFrameCallback((_) {
        if (mounted) widget.onOpenConversation(cid);
      });
    }
  }

  void _maybeRequestPermission() {
    if (_permissionAsked || !SystemNotificationService.isSupported) return;
    _permissionAsked = true;
    unawaited(SystemNotificationService.requestPermission());
  }

  @override
  void didUpdateWidget(covariant SystemNotificationBridge oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.ctrl != widget.ctrl) {
      _sub?.cancel();
      _sub = widget.ctrl.incomingMessages.listen(_onIncoming);
    }
    if (!oldWidget.enabled && widget.enabled) {
      _permissionAsked = false;
      _maybeRequestPermission();
    }
    if (widget.activeConversationId != null &&
        widget.activeConversationId != oldWidget.activeConversationId) {
      unawaited(
        SystemNotificationService.cancelConversation(
          widget.activeConversationId!,
        ),
      );
    }
  }

  @override
  void didChangeAppLifecycleState(AppLifecycleState state) {
    _lifecycle = state;
    if (state == AppLifecycleState.resumed &&
        widget.activeConversationId != null) {
      unawaited(
        SystemNotificationService.cancelConversation(
          widget.activeConversationId!,
        ),
      );
    }
  }

  void _onIncoming(EchoMessage msg) {
    if (!mounted) return;
    EchoConversation? conv;
    for (final c in widget.ctrl.conversations) {
      if (c.id == msg.conversationId) {
        conv = c;
        break;
      }
    }
    if (!shouldShowSystemNotification(
      enabled: widget.enabled,
      inAppBannerEnabled: widget.inAppBannerEnabled,
      appLocked: widget.ctrl.appLocked,
      lifecycle: _lifecycle,
      message: msg,
      activeConversationId: widget.activeConversationId,
      conversation: conv,
    )) {
      return;
    }
    final title = conv?.title ?? msg.senderName;
    final body = conv?.kind == ConversationKind.group
        ? '${msg.senderName}: ${stickerPreviewText(msg.body, msg.attachmentName)}'
        : stickerPreviewText(msg.body, msg.attachmentName);
    unawaited(
      SystemNotificationService.show(
        title: title,
        body: body,
        conversationId: msg.conversationId,
      ),
    );
  }

  @override
  void dispose() {
    WidgetsBinding.instance.removeObserver(this);
    _sub?.cancel();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) => const SizedBox.shrink();
}
