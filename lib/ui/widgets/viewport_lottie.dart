/// 低功耗 Lottie 动效组件：
/// - 透明支持内置 Gzip `.tgs` 资产与本地自定义 `.tgs` 文件；
/// - 监听最近 `Scrollable` 滚出视口与 App 切后台事件，离开可视区域自动暂停动画降低功耗；
/// - 支持面板内悬停/轻点按需预览模式（`playOnlyOnHover`），避免多格同时满帧耗电。
library;

import 'dart:typed_data';

import 'package:flutter/material.dart';
import 'package:lottie/lottie.dart';

import '../../api/lottie_catalog.dart';

class ViewportLottie extends StatefulWidget {
  const ViewportLottie.asset(
    String this.assetPath, {
    super.key,
    required this.size,
    this.playOnlyOnHover = false,
  }) : filePath = null;

  const ViewportLottie.file(
    String this.filePath, {
    super.key,
    required this.size,
    this.playOnlyOnHover = false,
  }) : assetPath = null;

  final String? assetPath;
  final String? filePath;
  final double size;
  final bool playOnlyOnHover;

  @override
  State<ViewportLottie> createState() => _ViewportLottieState();
}

class _ViewportLottieState extends State<ViewportLottie>
    with SingleTickerProviderStateMixin, WidgetsBindingObserver {
  late final AnimationController _controller;
  ScrollPosition? _scrollPosition;
  Uint8List? _jsonBytes;
  bool _compositionReady = false;
  bool _appResumed = true;
  bool _inViewport = true;
  bool _hovered = false;
  bool _visibilityCheckScheduled = false;

  @override
  void initState() {
    super.initState();
    _controller = AnimationController(vsync: this);
    WidgetsBinding.instance.addObserver(this);
    _loadBytes();
  }

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    final nextPos = Scrollable.maybeOf(context)?.position;
    if (nextPos != _scrollPosition) {
      _scrollPosition?.removeListener(_scheduleVisibilityCheck);
      _scrollPosition = nextPos;
      _scrollPosition?.addListener(_scheduleVisibilityCheck);
    }
    _scheduleVisibilityCheck();
  }

  @override
  void didUpdateWidget(covariant ViewportLottie oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.assetPath != widget.assetPath ||
        oldWidget.filePath != widget.filePath) {
      _compositionReady = false;
      _controller.stop();
      _loadBytes();
    } else if (oldWidget.playOnlyOnHover != widget.playOnlyOnHover) {
      _syncPlayback();
    }
  }

  @override
  void didChangeAppLifecycleState(AppLifecycleState state) {
    final resumed = state == AppLifecycleState.resumed;
    if (resumed != _appResumed) {
      _appResumed = resumed;
      _syncPlayback();
    }
  }

  Future<void> _loadBytes() async {
    try {
      final bytes = widget.assetPath != null
          ? await loadLottieJsonFromAsset(widget.assetPath!)
          : await loadLottieJsonFromFile(widget.filePath!);
      if (!mounted) return;
      setState(() => _jsonBytes = bytes);
      _scheduleVisibilityCheck();
    } on Object {
      if (!mounted) return;
      setState(() => _jsonBytes = null);
    }
  }

  void _scheduleVisibilityCheck() {
    if (_visibilityCheckScheduled || !mounted) return;
    _visibilityCheckScheduled = true;
    WidgetsBinding.instance.addPostFrameCallback((_) {
      _visibilityCheckScheduled = false;
      if (!mounted) return;
      _updateViewportVisibility();
    });
  }

  void _updateViewportVisibility() {
    final ro = context.findRenderObject();
    if (ro is! RenderBox || !ro.hasSize || !ro.attached) return;
    final topLeft = ro.localToGlobal(Offset.zero);
    final rect = topLeft & ro.size;
    final screen = MediaQuery.sizeOf(context);
    final viewport = Rect.fromLTWH(0, 0, screen.width, screen.height);
    // 预留半个尺寸边缘缓冲，避免紧贴边缘时高频抖动
    final visible = rect.overlaps(viewport.inflate(widget.size * 0.25));
    if (visible != _inViewport) {
      _inViewport = visible;
      _syncPlayback();
    }
  }

  bool get _shouldPlay {
    if (!_compositionReady || !_appResumed || !_inViewport) return false;
    if (widget.playOnlyOnHover && !_hovered) return false;
    return true;
  }

  void _syncPlayback() {
    if (!_compositionReady) return;
    if (_shouldPlay) {
      if (!_controller.isAnimating) {
        _controller.repeat();
      }
    } else if (_controller.isAnimating) {
      _controller.stop();
    }
  }

  @override
  void dispose() {
    _scrollPosition?.removeListener(_scheduleVisibilityCheck);
    WidgetsBinding.instance.removeObserver(this);
    _controller.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final bytes = _jsonBytes;
    final child = SizedBox.square(
      dimension: widget.size,
      child: bytes == null
          ? const SizedBox.shrink()
          : Lottie.memory(
              bytes,
              controller: _controller,
              fit: BoxFit.contain,
              frameRate: FrameRate.max,
              onLoaded: (composition) {
                if (!mounted) return;
                _controller.duration = composition.duration;
                _compositionReady = true;
                if (widget.playOnlyOnHover && !_hovered) {
                  // 静止态停在 25% 关键帧，预览表情比首帧更生动且零耗电
                  _controller.value = 0.25;
                }
                _syncPlayback();
              },
            ),
    );
    if (!widget.playOnlyOnHover) {
      return child;
    }
    return MouseRegion(
      onEnter: (_) {
        _hovered = true;
        _syncPlayback();
      },
      onExit: (_) {
        _hovered = false;
        _syncPlayback();
      },
      child: child,
    );
  }
}
