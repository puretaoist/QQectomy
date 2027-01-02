/// Telegram 13 风格主壳（基于 Flutter 原生 PageView / RefreshIndicator / SpringSimulation）：
/// - 4 槽悬浮玻璃胶囊底栏（按压缩放 + 长按 350ms 弹簧拖选 4 槽 + 320ms 图标形变 + 弹入未读角标 + 点当前槽回顶）
/// - 320ms `easeOutQuint` 水平滑页切 Tab（保留滚动与输入状态）
/// - 顶栏搜索图标原地展开搜索并平滑收起底栏 + 下拉刷新同步邮箱/中继
/// - 窄屏右滑推入 ChatPane + ≥600dp 平板/Windows 桌面双栏常驻分栏
library;

import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart' show SystemUiOverlayStyle;
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../api/echo_controller.dart';
import '../../api/echo_models.dart';
import '../../features/ai/ai_page.dart';
import '../../features/notifications/in_app_notification_banner.dart';
import '../../features/notifications/notifications_controller.dart';
import '../platform/app_breakpoints.dart';
import '../prefs/ui_prefs.dart';
import '../theme/motion.dart';
import '../theme/telegram_theme.dart';
import '../widgets/contact_group_dialogs.dart';
import '../widgets/glass_surface.dart';
import '../widgets/main_tab_bar.dart';
import '../widgets/tg_action_bar.dart';
import 'chat_pane.dart';
import 'chats_tab.dart';
import 'contacts_page.dart';
import 'my_profile_page.dart';
import 'settings_page.dart';

class HomeShell extends ConsumerStatefulWidget {
  const HomeShell({super.key});

  @override
  ConsumerState<HomeShell> createState() => _HomeShellState();
}

class _HomeShellState extends ConsumerState<HomeShell>
    with WidgetsBindingObserver {
  int _tab = 0;
  String? _selectedConversationId;
  bool _searchOpen = false;
  final PageController _pageCtl = PageController();
  final ScrollController _chatsScroll = ScrollController();
  final TextEditingController _searchCtl = TextEditingController();
  final FocusNode _searchFocus = FocusNode();
  String _searchQuery = '';
  Timer? _searchDebounce;
  int _searchSeq = 0;
  bool _msgSearching = false;
  List<EchoMessage> _msgSearchHits = const <EchoMessage>[];
  String? _jumpMessageId;
  int _jumpNonce = 0;

  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addObserver(this);
  }

  @override
  void didChangeAppLifecycleState(AppLifecycleState state) {
    if (state == AppLifecycleState.resumed && mounted) {
      unawaited(ref.read(echoControllerProvider).resumeSync());
    }
  }

  @override
  void dispose() {
    _searchDebounce?.cancel();
    WidgetsBinding.instance.removeObserver(this);
    _pageCtl.dispose();
    _chatsScroll.dispose();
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

  void _selectTab(int idx) {
    if (idx == _tab) {
      // 点当前 Tab 平滑回顶（对齐 TG MainTabsActivity）
      if (idx == 0 && _chatsScroll.hasClients && _chatsScroll.offset > 0) {
        _chatsScroll.animateTo(
          0,
          duration: const Duration(milliseconds: 260),
          curve: Curves.easeOutCubic,
        );
      }
      return;
    }
    setState(() {
      _tab = idx;
      if (idx != 0 && _searchOpen) {
        _searchOpen = false;
        _searchQuery = '';
        _searchCtl.clear();
        _searchFocus.unfocus();
      }
    });
    final isWide = AppBreakpoints.isTablet(MediaQuery.sizeOf(context).width);
    ref.read(echoControllerProvider).setPrimaryConversation(
        isWide || idx == 0 ? _selectedConversationId : null);
    if (_pageCtl.hasClients) {
      _pageCtl.animateToPage(
        idx,
        duration: const Duration(milliseconds: 320),
        curve: Curves.easeOutQuint,
      );
    }
  }

  void _openConversation(String convId, {String? jumpMessageId}) {
    ref.read(echoControllerProvider).setPrimaryConversation(convId);
    _searchDebounce?.cancel();
    _searchSeq++;
    setState(() {
      _selectedConversationId = convId;
      _jumpMessageId = jumpMessageId;
      if (jumpMessageId != null) _jumpNonce++;
      _tab = 0;
      _searchOpen = false;
      _searchQuery = '';
      _msgSearching = false;
      _msgSearchHits = const <EchoMessage>[];
      _searchCtl.clear();
    });
    if (_pageCtl.hasClients && _pageCtl.page?.round() != 0) {
      _pageCtl.jumpToPage(0);
    }
  }

  void _closeChat() {
    ref.read(echoControllerProvider).setPrimaryConversation(null);
    setState(() {
      _selectedConversationId = null;
      _jumpMessageId = null;
    });
  }

  void _toggleSearch(bool open) {
    _searchDebounce?.cancel();
    _searchSeq++;
    setState(() {
      _searchOpen = open;
      if (!open) {
        _searchQuery = '';
        _msgSearching = false;
        _msgSearchHits = const <EchoMessage>[];
        _searchCtl.clear();
      }
    });
    if (open) {
      WidgetsBinding.instance.addPostFrameCallback((_) {
        if (mounted) _searchFocus.requestFocus();
      });
    } else {
      _searchFocus.unfocus();
    }
  }

  /// 对齐 Telegram `DialogsSearchAdapter.searchDialogs`：200ms 防抖 + 代次防乱序覆盖。
  void _onSearchChanged(String raw, EchoController ctrl) {
    _searchDebounce?.cancel();
    final q = raw.trim();
    setState(() {
      _searchQuery = q;
      if (q.isEmpty) {
        _searchSeq++;
        _msgSearching = false;
        _msgSearchHits = const <EchoMessage>[];
      } else {
        _msgSearching = true;
      }
    });
    if (q.isEmpty) return;
    final seq = ++_searchSeq;
    _searchDebounce = Timer(const Duration(milliseconds: 200), () async {
      try {
        final hits = await ctrl.searchMessages(q, limit: 60);
        if (!mounted || seq != _searchSeq || _searchQuery != q) return;
        setState(() {
          _msgSearching = false;
          _msgSearchHits = hits;
        });
      } on Object {
        if (!mounted || seq != _searchSeq) return;
        setState(() {
          _msgSearching = false;
          _msgSearchHits = const <EchoMessage>[];
        });
      }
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
    final listBottomReserve = MainTabBar.wrapperHeight + bottomInset + 8;

    final unreadTotal = ctrl.acceptedConversations.fold<int>(
      0,
      (sum, c) => sum + ((!c.muted && c.unreadCount > 0) ? c.unreadCount : 0),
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

    final bar = MainTabBar(
      index: _tab,
      unreadTotal: unreadTotal,
      selfName: ctrl.identity?.displayName ?? '我',
      selfAvatarPath: ctrl.identity?.avatarPath,
      avatarCorners: prefs.avatarCorners,
      onSelect: _selectTab,
    );

    final pager = PageView(
      controller: _pageCtl,
      physics: const NeverScrollableScrollPhysics(),
      onPageChanged: (i) {
        if (i != _tab) setState(() => _tab = i);
      },
      children: <Widget>[
        _KeepAlivePage(
          child: ChatsTab(
            ctrl: ctrl,
            prefs: prefs,
            wide: wide,
            bottomReserve: listBottomReserve,
            scrollController: _chatsScroll,
            selectedConversationId: _selectedConversationId,
            searchOpen: _searchOpen,
            searchController: _searchCtl,
            searchFocus: _searchFocus,
            searchQuery: _searchQuery,
            msgSearching: _msgSearching,
            msgSearchHits: _msgSearchHits,
            onToggleSearch: _toggleSearch,
            onSearchChanged: (v) => _onSearchChanged(v, ctrl),
            onToggleDark: () =>
                ref.read(uiPrefsProvider.notifier).toggleDark(),
            onNewChat: () => _showNewChatSheet(context, ctrl),
            onOpenConversation: _openConversation,
          ),
        ),
        _KeepAlivePage(
          child: ContactsPage(
            onOpenConversation: _openConversation,
            onAddDirect: () => _showAddDirectDialog(context, ctrl),
            onCreateGroup: () => _showCreateGroupDialog(context, ctrl),
            bottomReserve: listBottomReserve,
          ),
        ),
        _KeepAlivePage(
          child: SettingsPage(
            bottomReserve: listBottomReserve,
            onOpenConversation: _openConversation,
          ),
        ),
        _KeepAlivePage(
          child: MyProfilePage(bottomReserve: listBottomReserve),
        ),
      ],
    );

    // 若当前打开的会话已被删除（例如删联系人同时清空记录），自动清理选中态避免残留孤儿 ChatPane
    final selectedExists = _selectedConversationId != null &&
        (!ctrl.initialized ||
            ctrl.conversations.any((c) => c.id == _selectedConversationId));
    if (_selectedConversationId != null && !selectedExists) {
      WidgetsBinding.instance.addPostFrameCallback((_) {
        if (!mounted) return;
        if (_selectedConversationId != null &&
            ctrl.conversations.every((c) => c.id != _selectedConversationId)) {
          setState(() => _selectedConversationId = null);
        }
      });
    }
    final activeConversationId = selectedExists ? _selectedConversationId : null;

    if (wide) {
      final sidebarWidth = AppBreakpoints.sidebarWidthFor(size.width);
      final showBar = !_searchOpen;
      return AnnotatedRegion<SystemUiOverlayStyle>(
        value: _overlayStyle(),
        child: PopScope(
          canPop: !_searchOpen && _tab == 0,
          onPopInvokedWithResult: (didPop, _) {
            if (didPop) return;
            if (_searchOpen) {
              _toggleSearch(false);
            } else if (_tab != 0) {
              _selectTab(0);
            }
          },
          child: Scaffold(
            backgroundColor: TelegramColors.bgApp,
            body: Stack(
              fit: StackFit.expand,
              children: <Widget>[
                Row(
                  children: <Widget>[
                    SizedBox(
                      width: sidebarWidth,
                      child: Stack(
                        children: <Widget>[
                          Positioned.fill(child: pager),
                          Positioned(
                            left: 0,
                            right: 0,
                            bottom: bottomInset,
                            child: _animatedTabBar(
                              Center(child: bar),
                              show: showBar,
                            ),
                          ),
                        ],
                      ),
                    ),
                    const VerticalDivider(),
                    Expanded(
                      child: activeConversationId == null
                          ? _WideChatPlaceholder(
                              onAdd: () => _showNewChatSheet(context, ctrl),
                            )
                          : ChatPane(
                              key: ValueKey<String>(activeConversationId),
                              conversationId: activeConversationId,
                              initialJumpMessageId: _jumpMessageId,
                              jumpNonce: _jumpNonce,
                            ),
                    ),
                  ],
                ),
                InAppNotificationBanner(
                  ctrl: ctrl,
                  enabled: prefs.inAppNotifications,
                  activeConversationId: activeConversationId,
                  avatarCorners: prefs.avatarCorners,
                  onOpenConversation: _openConversation,
                ),
                Positioned(
                  top: 0,
                  left: 0,
                  width: 0,
                  height: 0,
                  child: SystemNotificationBridge(
                    ctrl: ctrl,
                    enabled: prefs.systemNotifications,
                    inAppBannerEnabled: prefs.inAppNotifications,
                    activeConversationId: activeConversationId,
                    onOpenConversation: _openConversation,
                  ),
                ),
              ],
            ),
          ),
        ),
      );
    }

    // 窄屏：左栏常驻保活，打开会话时右滑推入 ChatPane，同时底栏平滑退场
    final inChat = _tab == 0 && activeConversationId != null;
    final showBar = !inChat && !_searchOpen;

    return AnnotatedRegion<SystemUiOverlayStyle>(
      value: _overlayStyle(),
      child: PopScope(
        canPop: !inChat && !_searchOpen && _tab == 0,
        onPopInvokedWithResult: (didPop, _) {
          if (didPop) return;
          if (inChat) {
            _closeChat();
          } else if (_searchOpen) {
            _toggleSearch(false);
          } else if (_tab != 0) {
            _selectTab(0);
          }
        },
        child: Scaffold(
          backgroundColor: TelegramColors.bgApp,
          body: Stack(
            fit: StackFit.expand,
            children: <Widget>[
              // 底层 4 槽主页（进对话时轻微左移视差）
              Positioned.fill(
                child: AnimatedSlide(
                  duration: const Duration(milliseconds: 220),
                  curve: Curves.easeOutCubic,
                  offset: inChat ? const Offset(-0.18, 0) : Offset.zero,
                  child: pager,
                ),
              ),
              // 悬浮玻璃底栏
              Positioned(
                left: 0,
                right: 0,
                bottom: bottomInset,
                child: _animatedTabBar(Align(child: bar), show: showBar),
              ),
              // 顶层聊天页：右滑进出（对齐 TG ActionBarLayout 推页手感）
              Positioned.fill(
                child: AnimatedSwitcher(
                  duration: const Duration(milliseconds: 210),
                  switchInCurve: Curves.easeOutCubic,
                  switchOutCurve: Curves.easeInCubic,
                  transitionBuilder: (child, anim) => SlideTransition(
                    position: Tween<Offset>(
                      begin: const Offset(1, 0),
                      end: Offset.zero,
                    ).animate(anim),
                    child: child,
                  ),
                  child: inChat
                      ? ChatPane(
                          key: ValueKey<String>(
                            'chat-$_selectedConversationId',
                          ),
                          conversationId: _selectedConversationId!,
                          onBack: _closeChat,
                          initialJumpMessageId: _jumpMessageId,
                          jumpNonce: _jumpNonce,
                        )
                      : const SizedBox.shrink(),
                ),
              ),
              InAppNotificationBanner(
                ctrl: ctrl,
                enabled: prefs.inAppNotifications,
                activeConversationId: inChat ? activeConversationId : null,
                avatarCorners: prefs.avatarCorners,
                onOpenConversation: _openConversation,
              ),
              Positioned(
                top: 0,
                left: 0,
                width: 0,
                height: 0,
                child: SystemNotificationBridge(
                  ctrl: ctrl,
                  enabled: prefs.systemNotifications,
                  inAppBannerEnabled: prefs.inAppNotifications,
                  activeConversationId: inChat ? activeConversationId : null,
                  onOpenConversation: _openConversation,
                ),
              ),
            ],
          ),
        ),
      ),
    );
  }

  Widget _animatedTabBar(Widget child, {required bool show}) => IgnorePointer(
        ignoring: !show,
        child: AnimatedSlide(
          duration: Motion.fast,
          curve: Curves.easeOutCubic,
          offset: show ? Offset.zero : const Offset(0, 0.35),
          child: AnimatedOpacity(
            duration: Motion.fast,
            curve: Curves.easeOutCubic,
            opacity: show ? 1 : 0,
            child: child,
          ),
        ),
      );

  Future<void> _showNewChatSheet(
    BuildContext context,
    EchoController ctrl,
  ) async {
    await showGlassSheet<void>(
      context: context,
      builder: (sheetCtx) => ListView(
        shrinkWrap: true,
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
              '新建去中心化小群（≤$kGroupMaxMembers人，含自己）',
              style: TextStyle(color: TelegramColors.textPrimary),
            ),
            subtitle: Text(
              '优先从已有联系人选人，主动发送签名群邀请',
              style: TextStyle(color: TelegramColors.textSecondary),
            ),
            onTap: () {
              Navigator.pop(sheetCtx);
              _showCreateGroupDialog(context, ctrl);
            },
          ),
          ListTile(
            leading: Icon(Icons.smart_toy_outlined, color: TelegramColors.accent),
            title: const Text('我的 Bot'),
            subtitle: const Text('创建和管理独立 Bot 账号（独立 npub）'),
            onTap: () {
              Navigator.pop(sheetCtx);
              Navigator.of(context).push(MaterialPageRoute<void>(
                builder: (_) => BotPage(
                  onOpenConversation: _openConversation,
                ),
              ));
            },
          ),
          ListTile(
            leading: Icon(Icons.bookmark_outline, color: TelegramColors.accent),
            title: Text(
              '我的设备 / 文件传输助手',
              style: TextStyle(color: TelegramColors.textPrimary),
            ),
            subtitle: Text(
              '独立本地备忘与文件入口，不伪装成普通好友',
              style: TextStyle(color: TelegramColors.textSecondary),
            ),
            onTap: () async {
              Navigator.pop(sheetCtx);
              final saved = await ctrl.openSavedMessages();
              if (!mounted) return;
              _openConversation(saved.id);
            },
          ),
          const SizedBox(height: 8),
        ],
      ),
    );
  }

  Future<void> _showAddDirectDialog(
    BuildContext context,
    EchoController ctrl,
  ) async {
    final conv = await showAddContactDialog(context, ctrl);
    if (conv != null && mounted) {
      _openConversation(conv.id);
    }
  }

  Future<void> _showCreateGroupDialog(
    BuildContext context,
    EchoController ctrl,
  ) async {
    final conv = await showCreateGroupDialog(context, ctrl);
    if (conv != null && mounted) {
      _openConversation(conv.id);
    }
  }
}

class _KeepAlivePage extends StatefulWidget {
  const _KeepAlivePage({required this.child});
  final Widget child;

  @override
  State<_KeepAlivePage> createState() => _KeepAlivePageState();
}

class _KeepAlivePageState extends State<_KeepAlivePage>
    with AutomaticKeepAliveClientMixin {
  @override
  bool get wantKeepAlive => true;

  @override
  Widget build(BuildContext context) {
    super.build(context);
    return widget.child;
  }
}

class _WideChatPlaceholder extends StatelessWidget {
  const _WideChatPlaceholder({required this.onAdd});
  final VoidCallback onAdd;

  @override
  Widget build(BuildContext context) => ColoredBox(
        color: TelegramColors.bgChat,
        child: Center(
          child: Container(
            padding: const EdgeInsets.symmetric(horizontal: 20, vertical: 14),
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
