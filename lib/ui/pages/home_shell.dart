/// Telegram 风格主壳（移植自 PenguinChat）：
/// 4 槽悬浮玻璃胶囊底栏（聊天 / 联系人 / 设置 / 我的）+ ≥600dp 平板/Windows 桌面双栏分栏。
library;

import 'dart:ui' as ui;

import 'package:flutter/material.dart';
import 'package:flutter/services.dart' show SystemUiOverlayStyle;
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../api/echo_controller.dart';
import '../../api/echo_models.dart';
import '../platform/app_breakpoints.dart';
import '../prefs/ui_prefs.dart';
import '../theme/motion.dart';
import '../theme/telegram_theme.dart';
import '../widgets/glass_capsule_border.dart';
import '../widgets/search_field_box.dart';
import '../widgets/telegram_avatar.dart';
import '../widgets/tg_action_bar.dart';
import 'chat_pane.dart';
import 'contacts_page.dart';
import 'my_profile_page.dart';
import 'settings_page.dart';

class HomeShell extends ConsumerStatefulWidget {
  const HomeShell({super.key});

  @override
  ConsumerState<HomeShell> createState() => _HomeShellState();
}

class _HomeShellState extends ConsumerState<HomeShell> {
  int _tab = 0;
  String? _selectedConversationId;
  final TextEditingController _searchCtl = TextEditingController();
  final FocusNode _searchFocus = FocusNode();
  String _searchQuery = '';
  Future<List<EchoMessage>>? _msgSearchFuture;

  @override
  void dispose() {
    _searchCtl.dispose();
    _searchFocus.dispose();
    super.dispose();
  }

  static SystemUiOverlayStyle _overlayStyle() {
    final icons = TelegramColors.isDark ? Brightness.light : Brightness.dark;
    return SystemUiOverlayStyle(
      statusBarColor: Colors.transparent,
      statusBarIconBrightness: icons,
      statusBarBrightness: icons,
      systemStatusBarContrastEnforced: false,
      systemNavigationBarColor: Colors.transparent,
      systemNavigationBarDividerColor: Colors.transparent,
      systemNavigationBarIconBrightness: icons,
      systemNavigationBarContrastEnforced: false,
    );
  }

  void _openConversation(String convId) {
    setState(() {
      _selectedConversationId = convId;
      _tab = 0;
    });
  }

  void _closeChat() {
    setState(() => _selectedConversationId = null);
  }

  void _onSearchChanged(String raw, EchoController ctrl) {
    final q = raw.trim();
    setState(() {
      _searchQuery = q;
      _msgSearchFuture = q.isEmpty ? null : ctrl.searchMessages(q);
    });
  }

  @override
  Widget build(BuildContext context) {
    applyThemePalette(ref);
    final prefs = ref.watch(uiPrefsProvider);
    final ctrl = ref.watch(echoControllerProvider);
    final size = MediaQuery.sizeOf(context);
    final wide = AppBreakpoints.isTablet(size.width);
    final bottomInset = MediaQuery.viewPaddingOf(context).bottom;
    final listBottomReserve = _MainTabBar.wrapperHeight + bottomInset + 8;

    final unreadTotal = ctrl.conversations.fold<int>(
      0,
      (sum, c) => sum + (c.unreadCount > 0 ? c.unreadCount : 0),
    );

    if (ctrl.bootError != null) {
      return AnnotatedRegion<SystemUiOverlayStyle>(
        value: _overlayStyle(),
        child: Scaffold(
          backgroundColor: TelegramColors.bgApp,
          body: Column(
            children: <Widget>[
              TgActionBar(
                topInset: MediaQuery.viewPaddingOf(context).top,
                title: 'QQectomy',
              ),
              Expanded(
                child: Center(
                  child: Padding(
                    padding: const EdgeInsets.all(24),
                    child: Text(
                      'Rust 内核加载失败：\n${ctrl.bootError}',
                      textAlign: TextAlign.center,
                      style: TextStyle(color: TelegramColors.textPrimary),
                    ),
                  ),
                ),
              ),
            ],
          ),
        ),
      );
    }

    if (!ctrl.initialized) {
      return AnnotatedRegion<SystemUiOverlayStyle>(
        value: _overlayStyle(),
        child: Scaffold(
          backgroundColor: TelegramColors.bgApp,
          body: const Center(child: CircularProgressIndicator()),
        ),
      );
    }

    final bar = _MainTabBar(
      index: _tab,
      unreadTotal: unreadTotal,
      selfName: ctrl.identity?.displayName ?? '我',
      avatarCorners: prefs.avatarCorners,
      onSelect: (idx) => setState(() => _tab = idx),
    );

    Widget activeTabWidget() => switch (_tab) {
      0 => _buildChatsTab(
        context: context,
        ctrl: ctrl,
        prefs: prefs,
        wide: wide,
        bottomReserve: listBottomReserve,
      ),
      1 => ContactsPage(
        onOpenConversation: _openConversation,
        onAddDirect: () => _showAddDirectDialog(context, ctrl),
        onCreateGroup: () => _showCreateGroupDialog(context, ctrl),
        bottomReserve: listBottomReserve,
      ),
      2 => SettingsPage(bottomReserve: listBottomReserve),
      _ => MyProfilePage(bottomReserve: listBottomReserve),
    };

    if (wide) {
      final sidebarWidth = AppBreakpoints.sidebarWidthFor(size.width);
      return AnnotatedRegion<SystemUiOverlayStyle>(
        value: _overlayStyle(),
        child: PopScope(
          canPop: _tab == 0,
          onPopInvokedWithResult: (didPop, _) {
            if (!didPop) setState(() => _tab = 0);
          },
          child: Scaffold(
            backgroundColor: TelegramColors.bgApp,
            body: Row(
              children: <Widget>[
                SizedBox(
                  width: sidebarWidth,
                  child: Stack(
                    children: <Widget>[
                      Positioned.fill(child: activeTabWidget()),
                      Positioned(
                        left: 0,
                        right: 0,
                        bottom: bottomInset,
                        child: Center(child: bar),
                      ),
                    ],
                  ),
                ),
                Container(width: 1, color: TelegramColors.divider),
                Expanded(
                  child: _selectedConversationId == null
                      ? _WideChatPlaceholder(
                          onAdd: () => _showNewChatSheet(context, ctrl),
                        )
                      : ChatPane(
                          key: ValueKey<String>(_selectedConversationId!),
                          conversationId: _selectedConversationId!,
                        ),
                ),
              ],
            ),
          ),
        ),
      );
    }

    // 窄屏：进入会话时隐藏胶囊底栏并右滑切入 ChatPane
    final inChat = _tab == 0 && _selectedConversationId != null;
    return AnnotatedRegion<SystemUiOverlayStyle>(
      value: _overlayStyle(),
      child: PopScope(
        canPop: !inChat && _tab == 0,
        onPopInvokedWithResult: (didPop, _) {
          if (didPop) return;
          if (inChat) {
            _closeChat();
          } else if (_tab != 0) {
            setState(() => _tab = 0);
          }
        },
        child: Scaffold(
          backgroundColor: TelegramColors.bgApp,
          body: Stack(
            children: <Widget>[
              Positioned.fill(
                child: AnimatedSwitcher(
                  duration: Motion.fast,
                  switchInCurve: Motion.enter,
                  switchOutCurve: Motion.exit,
                  transitionBuilder: (child, anim) =>
                      FadeTransition(opacity: anim, child: child),
                  child: inChat
                      ? ChatPane(
                          key: ValueKey<String>('chat-$_selectedConversationId'),
                          conversationId: _selectedConversationId!,
                          onBack: _closeChat,
                        )
                      : KeyedSubtree(
                          key: ValueKey<int>(_tab),
                          child: activeTabWidget(),
                        ),
                ),
              ),
              Positioned(
                left: 0,
                right: 0,
                bottom: bottomInset,
                child: IgnorePointer(
                  ignoring: inChat,
                  child: AnimatedSlide(
                    duration: Motion.fast,
                    curve: Curves.easeOutCubic,
                    offset: inChat ? const Offset(0, 0.35) : Offset.zero,
                    child: AnimatedOpacity(
                      duration: Motion.fast,
                      curve: Curves.easeOutCubic,
                      opacity: inChat ? 0 : 1,
                      child: Align(child: bar),
                    ),
                  ),
                ),
              ),
            ],
          ),
        ),
      ),
    );
  }

  Widget _buildChatsTab({
    required BuildContext context,
    required EchoController ctrl,
    required UiPrefs prefs,
    required bool wide,
    required double bottomReserve,
  }) {
    final topInset = MediaQuery.viewPaddingOf(context).top;
    final q = _searchQuery.toLowerCase();
    final filteredConvs = q.isEmpty
        ? ctrl.conversations
        : ctrl.conversations
            .where(
              (c) =>
                  c.title.toLowerCase().contains(q) ||
                  c.lastMessage.toLowerCase().contains(q) ||
                  (c.peerEmail?.toLowerCase().contains(q) ?? false),
            )
            .toList();

    return ColoredBox(
      color: TelegramColors.bgApp,
      child: Column(
        children: <Widget>[
          TgActionBar(
            topInset: topInset,
            title: 'QQectomy',
            subtitle:
                '⚡ Nostr ${ctrl.connectedRelayCount}/${ctrl.enabledRelayCount}'
                '  ·  ✉️ ${ctrl.emailConfig.enabled ? (ctrl.emailConnected ? "邮箱已连" : "邮箱待机") : "邮箱未配"}',
            actions: <Widget>[
              TgActionBar.iconButton(
                icon: prefs.dark
                    ? Icons.light_mode_outlined
                    : Icons.dark_mode_outlined,
                tooltip: prefs.dark ? '切换浅色模式' : '切换夜间模式',
                onPressed: () =>
                    ref.read(uiPrefsProvider.notifier).toggleDark(),
              ),
              TgActionBar.iconButton(
                icon: Icons.edit_outlined,
                tooltip: '新建私聊或加密小群',
                onPressed: () => _showNewChatSheet(context, ctrl),
              ),
            ],
          ),
          Padding(
            padding: const EdgeInsets.fromLTRB(12, 4, 12, 8),
            child: SearchFieldBox(
              controller: _searchCtl,
              focusNode: _searchFocus,
              hintText: '搜索对话或本地消息',
              onChanged: (v) => _onSearchChanged(v, ctrl),
              onCleared: () => _onSearchChanged('', ctrl),
            ),
          ),
          if (!prefs.disableDividers)
            Container(height: 0.7, color: TelegramColors.divider),
          Expanded(
            child: ctrl.conversations.isEmpty && q.isEmpty
                ? _EmptyConversations(
                    onAdd: () => _showNewChatSheet(context, ctrl),
                    bottomReserve: bottomReserve,
                  )
                : ListView(
                    padding: EdgeInsets.only(bottom: bottomReserve),
                    children: <Widget>[
                      for (int i = 0; i < filteredConvs.length; i++) ...<Widget>[
                        _DialogRow(
                          conversation: filteredConvs[i],
                          selected:
                              wide &&
                              filteredConvs[i].id == _selectedConversationId,
                          avatarCorners: prefs.avatarCorners,
                          onTap: () => _openConversation(filteredConvs[i].id),
                        ),
                        if (!prefs.disableDividers &&
                            i + 1 < filteredConvs.length)
                          Container(
                            height: 0.6,
                            margin: const EdgeInsets.only(left: 78),
                            color: TelegramColors.divider,
                          ),
                      ],
                      if (q.isNotEmpty && _msgSearchFuture != null)
                        FutureBuilder<List<EchoMessage>>(
                          future: _msgSearchFuture,
                          builder: (ctx, snap) {
                            final hits = snap.data;
                            if (hits == null || hits.isEmpty) {
                              if (filteredConvs.isEmpty &&
                                  snap.connectionState ==
                                      ConnectionState.done) {
                                return Padding(
                                  padding: const EdgeInsets.all(32),
                                  child: Center(
                                    child: Text(
                                      '没有匹配的对话或消息',
                                      style: TextStyle(
                                        color: TelegramColors.textSecondary,
                                      ),
                                    ),
                                  ),
                                );
                              }
                              return const SizedBox.shrink();
                            }
                            return Column(
                              crossAxisAlignment: CrossAxisAlignment.start,
                              children: <Widget>[
                                Padding(
                                  padding: const EdgeInsets.fromLTRB(
                                    16,
                                    14,
                                    16,
                                    6,
                                  ),
                                  child: Text(
                                    '本地消息记录 (${hits.length})',
                                    style: TextStyle(
                                      fontSize: 13,
                                      fontWeight: FontWeight.w600,
                                      color: TelegramColors.accent,
                                    ),
                                  ),
                                ),
                                for (final m in hits)
                                  ListTile(
                                    dense: true,
                                    title: Text(
                                      m.senderName,
                                      style: TextStyle(
                                        color: TelegramColors.textPrimary,
                                        fontWeight: FontWeight.w600,
                                      ),
                                    ),
                                    subtitle: Text(
                                      m.body,
                                      maxLines: 2,
                                      overflow: TextOverflow.ellipsis,
                                      style: TextStyle(
                                        color: TelegramColors.textSecondary,
                                      ),
                                    ),
                                    trailing: Text(
                                      m.transport == TransportKind.nostr
                                          ? '⚡Nostr'
                                          : '✉️邮箱',
                                      style: TextStyle(
                                        fontSize: 11.5,
                                        color: TelegramColors.textMuted,
                                      ),
                                    ),
                                    onTap: () =>
                                        _openConversation(m.conversationId),
                                  ),
                              ],
                            );
                          },
                        ),
                    ],
                  ),
          ),
        ],
      ),
    );
  }

  Future<void> _showNewChatSheet(
    BuildContext context,
    EchoController ctrl,
  ) async {
    await showModalBottomSheet<void>(
      context: context,
      backgroundColor: TelegramColors.isDark
          ? TelegramColors.bgHeader
          : TelegramColors.bgSidebar,
      builder: (sheetCtx) => SafeArea(
        child: Column(
          mainAxisSize: MainAxisSize.min,
          children: <Widget>[
            ListTile(
              leading: Icon(Icons.person_add_alt_1, color: TelegramColors.accent),
              title: Text(
                '新建私聊（Nostr npub / 邮箱 / 双绑定）',
                style: TextStyle(color: TelegramColors.textPrimary),
              ),
              subtitle: Text(
                '可只填 npub、只填邮箱，或两者都填支持自动兜底',
                style: TextStyle(color: TelegramColors.textSecondary),
              ),
              onTap: () {
                Navigator.pop(sheetCtx);
                _showAddDirectDialog(context, ctrl);
              },
            ),
            ListTile(
              leading: Icon(Icons.group_add, color: TelegramColors.accent),
              title: Text(
                '新建去中心化小群（≤30人）',
                style: TextStyle(color: TelegramColors.textPrimary),
              ),
              subtitle: Text(
                '支持 NIP-17 加密小群，或邮箱小群兜底',
                style: TextStyle(color: TelegramColors.textSecondary),
              ),
              onTap: () {
                Navigator.pop(sheetCtx);
                _showCreateGroupDialog(context, ctrl);
              },
            ),
          ],
        ),
      ),
    );
  }

  Future<void> _showAddDirectDialog(
    BuildContext context,
    EchoController ctrl,
  ) async {
    final nameCtl = TextEditingController();
    final npubCtl = TextEditingController();
    final emailCtl = TextEditingController();
    final ok = await showDialog<bool>(
      context: context,
      builder: (dlgCtx) => AlertDialog(
        title: const Text('添加联系人 / 私聊'),
        content: SingleChildScrollView(
          child: Column(
            mainAxisSize: MainAxisSize.min,
            children: <Widget>[
              TextField(
                controller: nameCtl,
                decoration: const InputDecoration(labelText: '备注名称'),
              ),
              TextField(
                controller: npubCtl,
                decoration: const InputDecoration(
                  labelText: 'Nostr 公钥（npub1... 或 64位 hex，主力）',
                ),
              ),
              TextField(
                controller: emailCtl,
                keyboardType: TextInputType.emailAddress,
                decoration: const InputDecoration(
                  labelText: '邮箱地址（如 xxx@qq.com，兜底/附件，可选）',
                ),
              ),
            ],
          ),
        ),
        actions: <Widget>[
          TextButton(
            onPressed: () => Navigator.pop(dlgCtx, false),
            child: const Text('取消'),
          ),
          FilledButton(
            onPressed: () => Navigator.pop(dlgCtx, true),
            child: const Text('确定'),
          ),
        ],
      ),
    );
    if (ok != true || !context.mounted) return;
    final messenger = ScaffoldMessenger.of(context);
    try {
      final conv = await ctrl.upsertDirectChat(
        name: nameCtl.text,
        npubOrHex: npubCtl.text,
        email: emailCtl.text,
      );
      if (!mounted) return;
      _openConversation(conv.id);
    } on Object catch (e) {
      messenger.showSnackBar(SnackBar(content: Text('$e')));
    }
  }

  Future<void> _showCreateGroupDialog(
    BuildContext context,
    EchoController ctrl,
  ) async {
    final titleCtl = TextEditingController();
    final membersCtl = TextEditingController();
    final ok = await showDialog<bool>(
      context: context,
      builder: (dlgCtx) => AlertDialog(
        title: const Text('新建加密小群'),
        content: SingleChildScrollView(
          child: Column(
            mainAxisSize: MainAxisSize.min,
            children: <Widget>[
              TextField(
                controller: titleCtl,
                decoration: const InputDecoration(labelText: '群名称'),
              ),
              TextField(
                controller: membersCtl,
                maxLines: 4,
                decoration: const InputDecoration(
                  labelText: '成员列表（每行一个 npub 或邮箱，最多30人）',
                ),
              ),
            ],
          ),
        ),
        actions: <Widget>[
          TextButton(
            onPressed: () => Navigator.pop(dlgCtx, false),
            child: const Text('取消'),
          ),
          FilledButton(
            onPressed: () => Navigator.pop(dlgCtx, true),
            child: const Text('创建'),
          ),
        ],
      ),
    );
    if (ok != true || !context.mounted) return;
    final members = membersCtl.text
        .split(RegExp(r'[\n,;]+'))
        .map((s) => s.trim())
        .where((s) => s.isNotEmpty)
        .toList();
    final messenger = ScaffoldMessenger.of(context);
    try {
      final conv = await ctrl.createGroupChat(
        title: titleCtl.text,
        members: members,
      );
      if (!mounted) return;
      _openConversation(conv.id);
    } on Object catch (e) {
      messenger.showSnackBar(SnackBar(content: Text('$e')));
    }
  }
}

/// Telegram 70dp 对话列表行。
class _DialogRow extends StatelessWidget {
  const _DialogRow({
    required this.conversation,
    required this.selected,
    required this.avatarCorners,
    required this.onTap,
  });

  final EchoConversation conversation;
  final bool selected;
  final double avatarCorners;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    final c = conversation;
    final timeLabel = _fmtShortTime(c.lastTime);
    return Material(
      color: selected
          ? TelegramColors.accent.withValues(alpha: 0.14)
          : Colors.transparent,
      child: InkWell(
        onTap: onTap,
        child: SizedBox(
          height: TelegramMetrics.chatRowHeight,
          child: Padding(
            padding: const EdgeInsets.symmetric(
              horizontal: TelegramMetrics.chatRowPadding,
            ),
            child: Row(
              children: <Widget>[
                TelegramAvatar(
                  name: c.title,
                  size: TelegramMetrics.avatarSize,
                  corners: avatarCorners,
                  isGroup: c.kind == ConversationKind.group,
                ),
                const SizedBox(width: TelegramMetrics.chatAvatarGap),
                Expanded(
                  child: Column(
                    mainAxisAlignment: MainAxisAlignment.center,
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: <Widget>[
                      Row(
                        children: <Widget>[
                          Expanded(
                            child: Row(
                              children: <Widget>[
                                Flexible(
                                  child: Text(
                                    c.title,
                                    maxLines: 1,
                                    overflow: TextOverflow.ellipsis,
                                    style: TextStyle(
                                      fontSize: TelegramMetrics.fontTitle,
                                      fontWeight: FontWeight.w600,
                                      color: TelegramColors.textPrimary,
                                    ),
                                  ),
                                ),
                                if (c.hasNostr)
                                  const Padding(
                                    padding: EdgeInsets.only(left: 4),
                                    child: Icon(
                                      Icons.bolt,
                                      size: 14,
                                      color: Colors.amber,
                                    ),
                                  ),
                                if (c.hasEmail)
                                  Padding(
                                    padding: const EdgeInsets.only(left: 2),
                                    child: Icon(
                                      Icons.mail_outline,
                                      size: 13.5,
                                      color: TelegramColors.accent,
                                    ),
                                  ),
                              ],
                            ),
                          ),
                          if (timeLabel.isNotEmpty) ...<Widget>[
                            const SizedBox(width: 6),
                            Text(
                              timeLabel,
                              style: TextStyle(
                                fontSize: TelegramMetrics.fontTimestamp,
                                color: TelegramColors.textMuted,
                              ),
                            ),
                          ],
                        ],
                      ),
                      const SizedBox(height: 4),
                      Row(
                        children: <Widget>[
                          Expanded(
                            child: Text(
                              c.lastMessage.isEmpty ? '点击开始加密对话' : c.lastMessage,
                              maxLines: 1,
                              overflow: TextOverflow.ellipsis,
                              style: TextStyle(
                                fontSize: 14.5,
                                color: TelegramColors.textSecondary,
                              ),
                            ),
                          ),
                          if (c.unreadCount > 0) ...<Widget>[
                            const SizedBox(width: 8),
                            Container(
                              constraints: const BoxConstraints(minWidth: 22),
                              height: 22,
                              padding: const EdgeInsets.symmetric(
                                horizontal: 6,
                              ),
                              decoration: BoxDecoration(
                                color: TelegramColors.badge,
                                borderRadius: BorderRadius.circular(11),
                              ),
                              alignment: Alignment.center,
                              child: Text(
                                '${c.unreadCount}',
                                style: const TextStyle(
                                  fontSize: 12,
                                  fontWeight: FontWeight.w600,
                                  color: Colors.white,
                                ),
                              ),
                            ),
                          ],
                        ],
                      ),
                    ],
                  ),
                ),
              ],
            ),
          ),
        ),
      ),
    );
  }

  static String _fmtShortTime(int unixSecs) {
    if (unixSecs <= 0) return '';
    final dt = DateTime.fromMillisecondsSinceEpoch(unixSecs * 1000);
    final now = DateTime.now();
    if (dt.year == now.year && dt.month == now.month && dt.day == now.day) {
      final hh = dt.hour.toString().padLeft(2, '0');
      final mm = dt.minute.toString().padLeft(2, '0');
      return '$hh:$mm';
    }
    return '${dt.month}/${dt.day}';
  }
}

/// Telegram 悬浮玻璃胶囊 4 槽底栏（移植自 PenguinChat MainTabsLayout）。
class _MainTabBar extends StatelessWidget {
  const _MainTabBar({
    required this.index,
    required this.unreadTotal,
    required this.selfName,
    required this.avatarCorners,
    required this.onSelect,
  });

  static const double wrapperHeight = 72;
  static const double capsuleInset = 7.666;
  static const double maxWidth = 344;
  static const double radius = 28;
  static const List<String> _labels = <String>['聊天', '联系人', '设置', '我的'];

  final int index;
  final int unreadTotal;
  final String selfName;
  final double avatarCorners;
  final ValueChanged<int> onSelect;

  @override
  Widget build(BuildContext context) {
    final screenW = MediaQuery.sizeOf(context).width;
    final barW = (screenW - 24).clamp(280.0, maxWidth);
    final innerW = barW - capsuleInset * 2;
    final tabW = (innerW - 8) / 4;

    return SizedBox(
      width: barW,
      height: wrapperHeight,
      child: Padding(
        padding: const EdgeInsets.all(capsuleInset),
        child: DecoratedBox(
          decoration: BoxDecoration(
            borderRadius: BorderRadius.circular(radius),
            boxShadow: GlassCapsule.shadows(),
          ),
          child: GlassCapsuleBorder(
            radius: radius,
            topColor: GlassCapsule.strokeTop(),
            bottomColor: GlassCapsule.strokeBottom(),
            strokeWidth: GlassCapsule.strokeWidth,
            child: ClipRRect(
              borderRadius: BorderRadius.circular(radius),
              child: BackdropFilter(
                filter: ui.ImageFilter.blur(
                  sigmaX: GlassCapsule.blurSigma,
                  sigmaY: GlassCapsule.blurSigma,
                ),
                child: ColoredBox(
                  color: GlassCapsule.fill(),
                  child: Padding(
                    padding: const EdgeInsets.all(4),
                    child: Stack(
                      children: <Widget>[
                        // 选中槽滑动胶囊底板（320ms EASE_OUT_QUINT，对齐 MainTabsLayout）
                        AnimatedPositioned(
                          duration: const Duration(milliseconds: 320),
                          curve: const Cubic(0.22, 1, 0.36, 1),
                          left: index * tabW,
                          top: 0,
                          bottom: 0,
                          width: tabW,
                          child: DecoratedBox(
                            decoration: BoxDecoration(
                              color: TelegramColors.glassTabSelected.withValues(
                                alpha: TelegramColors.isDark ? 0.18 : 0.13,
                              ),
                              borderRadius: BorderRadius.circular(radius - 4),
                            ),
                          ),
                        ),
                        Row(
                          children: <Widget>[
                            for (int i = 0; i < 4; i++)
                              Expanded(
                                child: _GlassTabButton(
                                  index: i,
                                  label: _labels[i],
                                  selected: i == index,
                                  unreadTotal: i == 0 ? unreadTotal : 0,
                                  selfName: selfName,
                                  avatarCorners: avatarCorners,
                                  onTap: () => onSelect(i),
                                ),
                              ),
                          ],
                        ),
                      ],
                    ),
                  ),
                ),
              ),
            ),
          ),
        ),
      ),
    );
  }
}

class _GlassTabButton extends StatelessWidget {
  const _GlassTabButton({
    required this.index,
    required this.label,
    required this.selected,
    required this.unreadTotal,
    required this.selfName,
    required this.avatarCorners,
    required this.onTap,
  });

  final int index;
  final String label;
  final bool selected;
  final int unreadTotal;
  final String selfName;
  final double avatarCorners;
  final VoidCallback onTap;

  static const List<(IconData, IconData)> _icons = <(IconData, IconData)>[
    (Icons.chat_bubble_outline, Icons.chat_bubble),
    (Icons.people_outline, Icons.people),
    (Icons.settings_outlined, Icons.settings),
  ];

  @override
  Widget build(BuildContext context) {
    final fg = selected
        ? TelegramColors.glassTabSelectedText
        : TelegramColors.glassTabUnselected.withValues(
            alpha: TelegramColors.isDark ? 0.72 : 0.78,
          );
    Widget glyph;
    if (index < 3) {
      final (outlined, filled) = _icons[index];
      glyph = Icon(selected ? filled : outlined, size: 22, color: fg);
    } else {
      glyph = Container(
        padding: const EdgeInsets.all(1.5),
        decoration: BoxDecoration(
          shape: BoxShape.circle,
          border: Border.all(
            color: selected ? TelegramColors.accent : Colors.transparent,
            width: 1.5,
          ),
        ),
        child: TelegramAvatar(
          name: selfName,
          size: 20,
          corners: avatarCorners,
        ),
      );
    }

    if (unreadTotal > 0) {
      glyph = Stack(
        clipBehavior: Clip.none,
        children: <Widget>[
          glyph,
          Positioned(
            right: -9,
            top: -5,
            child: Container(
              constraints: const BoxConstraints(minWidth: 16),
              height: 16,
              padding: const EdgeInsets.symmetric(horizontal: 4),
              decoration: BoxDecoration(
                color: TelegramColors.accent,
                borderRadius: BorderRadius.circular(8),
              ),
              alignment: Alignment.center,
              child: Text(
                unreadTotal > 99 ? '99+' : '$unreadTotal',
                style: const TextStyle(
                  fontSize: 9.5,
                  fontWeight: FontWeight.w700,
                  color: Colors.white,
                ),
              ),
            ),
          ),
        ],
      );
    }

    return InkWell(
      onTap: onTap,
      borderRadius: BorderRadius.circular(24),
      child: Column(
        mainAxisAlignment: MainAxisAlignment.center,
        children: <Widget>[
          glyph,
          const SizedBox(height: 2),
          Text(
            label,
            maxLines: 1,
            overflow: TextOverflow.ellipsis,
            style: TextStyle(
              fontSize: 11,
              fontWeight: selected ? FontWeight.w600 : FontWeight.w500,
              color: fg,
            ),
          ),
        ],
      ),
    );
  }
}

class _EmptyConversations extends StatelessWidget {
  const _EmptyConversations({
    required this.onAdd,
    required this.bottomReserve,
  });

  final VoidCallback onAdd;
  final double bottomReserve;

  @override
  Widget build(BuildContext context) => Center(
    child: Padding(
      padding: EdgeInsets.fromLTRB(28, 20, 28, bottomReserve),
      child: Column(
        mainAxisSize: MainAxisSize.min,
        children: <Widget>[
          Icon(Icons.bolt, size: 54, color: TelegramColors.accent),
          const SizedBox(height: 12),
          Text(
            '零服务器轻量 IM',
            style: TextStyle(
              fontSize: 18,
              fontWeight: FontWeight.w600,
              color: TelegramColors.textPrimary,
            ),
          ),
          const SizedBox(height: 6),
          Text(
            'Nostr 主力秒级端到端加密聊天，\n大附件或离线兜底自动走 QQ 邮箱 / 标准邮箱。',
            textAlign: TextAlign.center,
            style: TextStyle(
              fontSize: 13.5,
              color: TelegramColors.textSecondary,
            ),
          ),
          const SizedBox(height: 18),
          FilledButton.icon(
            onPressed: onAdd,
            icon: const Icon(Icons.person_add_alt_1),
            label: const Text('添加第一位联系人'),
          ),
        ],
      ),
    ),
  );
}

class _WideChatPlaceholder extends StatelessWidget {
  const _WideChatPlaceholder({required this.onAdd});
  final VoidCallback onAdd;

  @override
  Widget build(BuildContext context) => ColoredBox(
    color: TelegramColors.bgChat,
    child: Center(
      child: Container(
        padding: const EdgeInsets.symmetric(horizontal: 20, vertical: 12),
        decoration: BoxDecoration(
          color: TelegramColors.isDark
              ? Colors.black.withValues(alpha: 0.28)
              : Colors.black.withValues(alpha: 0.08),
          borderRadius: BorderRadius.circular(18),
        ),
        child: Column(
          mainAxisSize: MainAxisSize.min,
          children: <Widget>[
            Text(
              '选择一个对话开始加密聊天',
              style: TextStyle(
                fontSize: 14.5,
                color: TelegramColors.textPrimary,
              ),
            ),
            const SizedBox(height: 10),
            TextButton.icon(
              onPressed: onAdd,
              icon: const Icon(Icons.person_add_alt_1, size: 18),
              label: const Text('或新建私聊 / 加密小群'),
            ),
          ],
        ),
      ),
    ),
  );
}
