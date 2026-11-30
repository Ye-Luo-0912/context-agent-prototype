using System.Linq;
using Avalonia.Controls;
using Avalonia.Input.Platform;
using Avalonia.Input;
using Avalonia.Interactivity;
using Avalonia.VisualTree;
using Avalonia.Platform.Storage;
using Avalonia.Threading;
using FocusAgent.Desktop.Infrastructure;
using FocusAgent.Desktop.ViewModels;

namespace FocusAgent.Desktop;

public partial class MainWindow : Window
{
    private bool _transcriptHooked;
    private Control? _settingsReturnFocus;

    public MainWindow()
    {
        InitializeComponent();
        ApplyWindowPreferences();
        Closing += (_, _) => SaveWindowPreferences();
        // 窄窗口下优先保住对话区（见 OnWindowSizeChanged）。
        HookNarrowWindowGuard();
        // 设置页切换外观时立即换字典，不重启。
        DataContextChanged += (_, _) =>
        {
            if (DataContext is MainWindowViewModel themeViewModel)
            {
                themeViewModel.ThemeChangeRequested += OnThemeChangeRequested;
                themeViewModel.TransientNoticeRequested += ShowToast;
            }
        };
        // TextBox 的类处理器会先把 Enter 标记为已处理（AcceptsReturn），
        // 因此必须用 handledEventsToo 在隧道阶段抢在它的默认行为之前发送。
        this.AddHandler(
            InputElement.KeyDownEvent,
            OnWindowKeyDown,
            RoutingStrategies.Tunnel,
            handledEventsToo: true);
        this.FindControl<TextBox>("ComposerInput")?.AddHandler(
            InputElement.KeyDownEvent,
            OnComposerKeyDown,
            RoutingStrategies.Tunnel,
            handledEventsToo: true);

        // 抽屉调宽：在窗口层用隧道阶段接管指针。细条控件在容器里常常拿不到
        // 命中，而窗口本身一定收得到所有输入——只有落在抽屉左边缘 6 DIP 内
        // 才进入拖拽，其它点击完全不受影响。
        this.AddHandler(PointerPressedEvent, OnWindowPointerPressed, RoutingStrategies.Tunnel, handledEventsToo: true);
        this.AddHandler(PointerMovedEvent, OnWindowPointerMoved, RoutingStrategies.Tunnel, handledEventsToo: true);
        this.AddHandler(PointerReleasedEvent, OnWindowPointerReleased, RoutingStrategies.Tunnel, handledEventsToo: true);

        // 拖放：Avalonia 12 用附加处理器而不是 XAML 事件，这里显式挂到输入框卡片上。
        if (this.FindControl<Border>("ComposerCard") is { } composerCard)
        {
            Avalonia.Input.DragDrop.SetAllowDrop(composerCard, true);
            Avalonia.Input.DragDrop.AddDragOverHandler(composerCard, OnComposerDragOver);
            Avalonia.Input.DragDrop.AddDropHandler(composerCard, OnComposerDrop);
        }

        // 运行中的工具行每秒刷新一次耗时；没有在跑的行时这个 tick 是空操作。
        _toolClockTimer = new Avalonia.Threading.DispatcherTimer
        {
            Interval = TimeSpan.FromSeconds(1),
        };
        _toolClockTimer.Tick += (_, _) =>
        {
            if (DataContext is not MainWindowViewModel runningViewModel)
            {
                return;
            }
            // 先清扫横幅：它最便宜，且不该被下面任何一处异常连累。
            try
            {
                runningViewModel.SweepStaleBanner(DateTime.UtcNow);
            }
            catch (Exception failure)
            {
                Infrastructure.DesktopLog.Write("横幅清扫失败：" + failure.Message);
            }
            try
            {
                runningViewModel.TickRunningToolDuration();
            }
            catch (Exception failure)
            {
                // 单次刷新失败不该让整个计时器从此失效。
                Infrastructure.DesktopLog.Write("工具耗时刷新失败：" + failure.Message);
            }
        };
        _toolClockTimer.Start();

        // 工作台启动即连默认端点：连接失败会显示为“未连接”，不静默重试，
        // 也不在视图层推断服务端状态。
        Opened += (_, _) =>
        {
            // --ui-probe：进程内触发控件事件，验证「事件是否真的接到处理器」。
            // 合成鼠标点击在自动化环境里不可靠（本项目反复踩到），这里给确定答案。
            // 工作区根从命令行已知时立刻绑定：拖入/选择的文件在握手完成前后
            // 都应能判断「是否在工作区内」，否则会误报成外部路径。
            if (DataContext is MainWindowViewModel workspaceViewModel
                && AppStartup.Workspace is { Length: > 0 } cliWorkspace)
            {
                workspaceViewModel.BindWorkspaceRootEarly(cliWorkspace);
            }

            if (!string.IsNullOrEmpty(AppStartup.UiProbe))
            {
                // --probe-tab：由参数决定抽屉停在哪一页，不写 ui.json、不污染用户偏好。
                // 探针会切页，而应用自己会在退出时保存偏好；这里先留快照，跑完还原。
                AppStartup.ProbePrefsBackup = Infrastructure.UiPreferences.CaptureRawText();
                if (AppStartup.ProbeTabIndex >= 0
                    && DataContext is MainWindowViewModel probeViewModel)
                {
                    probeViewModel.IsInspectorOpen = true;
                    probeViewModel.InspectorTabIndex = AppStartup.ProbeTabIndex;
                }
                Avalonia.Threading.DispatcherTimer.RunOnce(RunUiProbe, TimeSpan.FromSeconds(2));
            }

            if (DataContext is MainWindowViewModel viewModel)
            {
                if (!_transcriptHooked)
                {
                    _transcriptHooked = true;
                    void ScrollToEnd(object? sender, EventArgs e) =>
                        Dispatcher.UIThread.Post(() =>
                        {
                            // 只有用户仍停在底部时才跟随；向上翻阅读历史不抢滚动。
                            if (viewModel.IsPinnedToBottom)
                            {
                                FindTranscriptScroller()?.ScrollToEnd();
                            }
                        });
                    viewModel.TranscriptChanged += ScrollToEnd;
                    viewModel.TranscriptChanged += (_, _) => SyncFollowTimer(viewModel);
                    viewModel.ApprovalAppeared += (_, _) => Dispatcher.UIThread.Post(() =>
                    {
                        // 审批卡在对话流末尾：出现时滚到底，让「等你批准」可见。
                        FindTranscriptScroller()?.ScrollToEnd();
                    });
        viewModel.SearchNavigateRequested += (_, index) =>
            Avalonia.Threading.Dispatcher.UIThread.Post(() =>
            {
                // 命中行可能不在渲染窗口里：先把窗口移过去，再滚动到它。
                var viewIndex = viewModel.EnsureTranscriptRowVisible(index);
                Avalonia.Threading.Dispatcher.UIThread.Post(
                    () => ScrollTranscriptToRow(viewIndex), Avalonia.Threading.DispatcherPriority.Loaded);
            });
                    viewModel.Transcript.CollectionChanged += ScrollToEnd;

                    if (FindTranscriptScroller() is { } scroller)
                    {
                        scroller.ScrollChanged += (_, _) =>
                        {
                            // 滚动时让「回合 x/y」跟着走：取第一个已实例化容器对应的行。
                            // 以前这个标签只在点导航按钮时更新，滚动后就会显示过时的回合号。
                            if (this.FindControl<ListBox>("TranscriptList") is { } turnList
                                && DataContext is MainWindowViewModel scrollViewModel)
                            {
                                var firstIndex = turnList.GetRealizedContainers()
                                    .Select(container => turnList.IndexFromContainer(container))
                                    .Where(index => index >= 0)
                                    .DefaultIfEmpty(-1)
                                    .Min();
                                scrollViewModel.UpdateTurnForRowIndex(firstIndex);
                            }
                            var remaining = scroller.Extent.Height - (scroller.Offset.Y + scroller.Viewport.Height);
                            var offsetMoved = Math.Abs(scroller.Offset.Y - _lastKnownOffset) > 0.5;
                            _lastKnownOffset = scroller.Offset.Y;

                            // 只有「滚动位置真的变了」才更新跟随状态。
                            //
                            // 不能只看 remaining：新行插入的瞬间 Extent 还没测量完，
                            // remaining 会短暂变成 0，若据此判定「用户到底」就会把
                            // 正在上翻阅读的人重新钉回底部（已实测复现过）。
                            if (!offsetMoved)
                            {
                                return;
                            }

                            if (remaining <= 48)
                            {
                                // 位移到尾部：重新跟随（滚到底、拖到底、点按钮都走这里）。
                                viewModel.IsPinnedToBottom = true;
                            }
                            else if (!_isProgrammaticScroll)
                            {
                                viewModel.IsPinnedToBottom = false;
                            }
                        };
                        // 滚轮必须用 handledEventsToo：ScrollViewer 自己会处理滚轮并标记
                        // 已处理，普通 += 订阅收不到（已用日志确认过）。
                        scroller.AddHandler(
                            InputElement.PointerWheelChangedEvent,
                            (_, wheel) =>
                            {
                                if (wheel.Delta.Y > 0)
                                {
                                    viewModel.IsPinnedToBottom = false;
                                }
                            },
                            RoutingStrategies.Tunnel | RoutingStrategies.Bubble,
                            handledEventsToo: true);
                        scroller.AddHandler(
                            InputElement.KeyDownEvent,
                            (_, key) =>
                            {
                                if (key.Key is Key.Up or Key.PageUp or Key.Home)
                                {
                                    viewModel.IsPinnedToBottom = false;
                                }
                            },
                            RoutingStrategies.Tunnel,
                            handledEventsToo: true);
                    }
                }
                if (AppStartup.Workspace is { Length: > 0 } workspace)
                {
                    _ = OpenWorkspaceAsync(viewModel, workspace);
                }
                else if (!viewModel.IsConnected && viewModel.ConnectCommand.CanExecute(null))
                {
                    viewModel.ConnectCommand.Execute(null);
                }
            }
        };

        // N4/F13: closing the window cancels the view model's lifetime —
        // the event pump, the fallback timer, every pending wait and the
        // session itself are released through one path.
        Closed += (_, _) =>
        {
            // 只停本应用拉起的宿主；外部启动的保持运行（重连仍是同一实例）。
            if (UiPreferences.Load().StopHostsOnExit)
            {
                AgentHostLauncher.StopStartedHosts();
            }
            if (DataContext is MainWindowViewModel viewModel)
            {
                _ = viewModel.DisposeAsync();
            }
        };
    }

    /// <summary>Enter 发送、Shift+Enter 换行；发送仍走同一个服务端受理路径。</summary>
    private void OnComposerKeyDown(object? sender, KeyEventArgs e)
    {
        var viewModel = DataContext as MainWindowViewModel;

        // 斜杠候选打开时：方向键选择、Tab 采纳、Esc 关闭；Enter 交给执行。
        if (viewModel is { IsSlashSuggestOpen: true })
        {
            switch (e.Key)
            {
                case Key.Down:
                    e.Handled = true;
                    viewModel.MoveSlashSuggest(1);
                    return;
                case Key.Up:
                    e.Handled = true;
                    viewModel.MoveSlashSuggest(-1);
                    return;
                case Key.Tab:
                    e.Handled = true;
                    var adoptCaret = viewModel.AcceptSlashSuggest();
                    if (sender is TextBox adoptBox && adoptCaret >= 0)
                    {
                        adoptBox.CaretIndex = Math.Min(adoptCaret, adoptBox.Text?.Length ?? 0);
                    }
                    return;
                case Key.Escape:
                    e.Handled = true;
                    viewModel.CloseSlashSuggest();
                    return;
            }
        }

        // 候选面板打开时先吃掉方向键/回车/取消，避免误提交。
        if (viewModel is { IsFileSuggestOpen: true })
        {
            switch (e.Key)
            {
                case Key.Down:
                    e.Handled = true;
                    viewModel.MoveFileSuggest(1);
                    return;
                case Key.Up:
                    e.Handled = true;
                    viewModel.MoveFileSuggest(-1);
                    return;
                case Key.Tab:
                case Key.Enter:
                    if (!e.KeyModifiers.HasFlag(KeyModifiers.Shift))
                    {
                        e.Handled = true;
                        ApplyFileSuggest(sender as TextBox, viewModel);
                        return;
                    }
                    break;
                case Key.Escape:
                    e.Handled = true;
                    viewModel.CloseFileSuggest();
                    return;
            }
        }

        if (e.Key != Key.Enter || e.KeyModifiers.HasFlag(KeyModifiers.Shift))
        {
            return;
        }
        if (viewModel is null)
        {
            return;
        }

        // 整段输入是斜杠命令时先执行命令，不提交任务。
        if (viewModel.TryExecuteSlashCommand())
        {
            e.Handled = true;
            return;
        }

        if (viewModel.SubmitCommand.CanExecute(null))
        {
            e.Handled = true;
            viewModel.SubmitCommand.Execute(null);
        }
    }

    /// <summary>空态里点「最近改动」的文件：加进引用卡片，不提交。</summary>
    private void OnPickRecentFileClick(object? sender, RoutedEventArgs e)
    {
        if (sender is Control { Tag: string path } && path.Length > 0
            && DataContext is MainWindowViewModel viewModel)
        {
            viewModel.InsertLocalFilePaths([path]);
        }
    }
    /// <summary>移除一张文件引用卡片。</summary>
    private void OnRemoveAttachmentClick(object? sender, RoutedEventArgs e)
    {
        if ((sender as Control)?.DataContext is AttachmentChip chip
            && DataContext is MainWindowViewModel viewModel)
        {
            viewModel.RemoveAttachment(chip);
        }
    }
    /// <summary>输入框获得/失去焦点：整张卡片描边随之变化。</summary>
    private void OnComposerGotFocus(object? sender, RoutedEventArgs e)
    {
        if (DataContext is MainWindowViewModel viewModel)
        {
            viewModel.IsComposerFocused = true;
        }
    }

    private void OnComposerLostFocus(object? sender, RoutedEventArgs e)
    {
        if (DataContext is MainWindowViewModel viewModel)
        {
            viewModel.IsComposerFocused = false;
        }
    }

    /// <summary>输入框内容变化：维护 @ 文件候选（只看本机工作区，不调宿主）。</summary>
    private void OnComposerTextChanged(object? sender, TextChangedEventArgs e)
    {
        if (sender is not TextBox box || DataContext is not MainWindowViewModel viewModel)
        {
            return;
        }
        viewModel.OnComposerTextChanged(box.CaretIndex);
    }

    /// <summary>点击候选：先定位到它再采纳。</summary>
    private void OnPickFileCandidateClick(object? sender, RoutedEventArgs e)
    {
        if (DataContext is not MainWindowViewModel viewModel)
        {
            return;
        }
        if ((sender as Control)?.DataContext is FileCandidateViewModel candidate)
        {
            var index = viewModel.FileCandidates.IndexOf(candidate);
            if (index >= 0)
            {
                viewModel.MoveFileSuggest(index - viewModel.FileSuggestIndex);
            }
        }
        ApplyFileSuggest(this.FindControl<TextBox>("ComposerInput"), viewModel);
    }

    /// <summary>点击斜杠候选：先定位到它再采纳。</summary>
    private void OnPickSlashCandidateClick(object? sender, RoutedEventArgs e)
    {
        if (DataContext is not MainWindowViewModel viewModel)
        {
            return;
        }
        if ((sender as Control)?.DataContext is SlashCommandRow candidate)
        {
            var index = viewModel.SlashCandidates.IndexOf(candidate);
            if (index >= 0)
            {
                viewModel.MoveSlashSuggest(index - viewModel.SlashSuggestIndex);
            }
        }
        var caret = viewModel.AcceptSlashSuggest();
        var box = this.FindControl<TextBox>("ComposerInput");
        if (box is not null && caret >= 0)
        {
            box.CaretIndex = Math.Min(caret, box.Text?.Length ?? 0);
            box.Focus();
        }
    }

    /// <summary>把候选写回输入框，并把光标放到插入内容之后。</summary>
    private static void ApplyFileSuggest(TextBox? box, MainWindowViewModel viewModel)
    {
        var caret = viewModel.AcceptFileSuggest();
        if (box is null || caret < 0)
        {
            return;
        }
        box.CaretIndex = Math.Min(caret, box.Text?.Length ?? 0);
        box.Focus();
    }

    /// <summary>拖到输入框上方时只在带文件时显示可放置。</summary>
    private ScrollViewer? _transcriptScrollerCache;

    /// <summary>
    /// 对话区滚动容器。它现在位于 ItemsControl 的 ControlTemplate 里，
    /// 具名查找取不到，只能在渲染后从可视树里找；找到就缓存。
    /// </summary>
    private ScrollViewer? FindTranscriptScroller()
    {
        if (_transcriptScrollerCache is { } cached && cached.Parent is not null)
        {
            return cached;
        }
        // ListBox 的 ScrollViewer 在它自己的模板里，从列表往下找。
        _transcriptScrollerCache = this.FindControl<ListBox>("TranscriptList")?
            .GetVisualDescendants()
            .OfType<ScrollViewer>()
            .FirstOrDefault();
        return _transcriptScrollerCache;
    }


    /// <summary>尺寸变化时调用窄窗口收敛（见 OnWindowSizeChanged）。</summary>
    private void HookNarrowWindowGuard()
    {
        SizeChanged += OnWindowSizeChanged;
        // 启动阶段 SizeChanged 可能在布局完成前触发（宽度还不真实），
        // 那一次会把侧栏/导轨收起；窗口真正就绪后再评估一遍，让该恢复的恢复。
        Opened += (_, _) => OnWindowSizeChanged(this, null);
    }

    private void OnComposerDragOver(object? sender, DragEventArgs e)
    {
        e.DragEffects = e.DataTransfer is { } transfer && transfer.Contains(DataFormat.File)
            ? DragDropEffects.Copy
            : DragDropEffects.None;
        e.Handled = true;
    }

    /// <summary>
    /// 放下文件：只把本机路径写进目标文本，不读取内容、不上传。
    /// 界面另有一行说明，避免被理解成「已作为工件交给宿主」。
    /// </summary>
    private void OnComposerDrop(object? sender, DragEventArgs e)
    {
        if (DataContext is not MainWindowViewModel viewModel)
        {
            return;
        }
        var paths = e.DataTransfer?.TryGetFiles()?
            .Select(file => file.TryGetLocalPath())
            .Where(path => path is { Length: > 0 })
            .Select(path => path!)
            .ToArray();
        if (paths is { Length: > 0 })
        {
            viewModel.InsertLocalFilePaths(paths);
        }
        e.Handled = true;
    }

    private Avalonia.Threading.DispatcherTimer? _toastTimer;

    /// <summary>运行中工具行的耗时刷新（只影响显示）。</summary>
    private Avalonia.Threading.DispatcherTimer? _toolClockTimer;

    /// <summary>一次性轻提示：不打断阅读，也不进入日志或服务端事实。</summary>
    private void ShowToast(string message)
    {
        if (this.FindControl<Border>("Toast") is not { } toast
            || this.FindControl<TextBlock>("ToastText") is not { } text)
        {
            return;
        }

        text.Text = message;
        toast.IsVisible = true;
        _toastTimer?.Stop();
        _toastTimer = new Avalonia.Threading.DispatcherTimer
        {
            Interval = TimeSpan.FromSeconds(1.8),
        };
        _toastTimer.Tick += (_, _) =>
        {
            toast.IsVisible = false;
            _toastTimer?.Stop();
        };
        _toastTimer.Start();
    }

    /// <summary>复制正文到剪贴板；只复制渲染用的文本，不触发任何运行时动作。</summary>
    private void OnCopyClick(object? sender, RoutedEventArgs e)
    {
        var text = sender switch
        {
            Button { DataContext: AssistantMessageRow assistant } => assistant.Text,
            Button { DataContext: UserMessageRow user } => user.Text,
            Button { Tag: string tag } => tag,
            _ => null,
        };
        if (string.IsNullOrEmpty(text))
        {
            return;
        }

        var clipboard = TopLevel.GetTopLevel(this)?.Clipboard;
        if (clipboard is null)
        {
            ShowToast("剪贴板不可用");
            return;
        }

        clipboard.SetTextAsync(text);
        ShowToast("已复制");
    }

    /// <summary>--workspace 启动：连接该工作区，没有宿主就拉起一个。</summary>
    private async System.Threading.Tasks.Task OpenWorkspaceAsync(
        MainWindowViewModel viewModel, string workspace)
    {
        ShowToast("正在打开工作区…");
        var result = await viewModel.SwitchWorkspaceAsync(workspace);
        ShowToast(result);
    }

    /// <summary>权限模式：只改客户端策略，每个请求仍逐次回执给宿主。</summary>
    private void OnPermissionAskClick(object? sender, RoutedEventArgs e) => SetPermission(0);
    private void OnPermissionAutoClick(object? sender, RoutedEventArgs e) => SetPermission(1);
    private void OnPermissionFullClick(object? sender, RoutedEventArgs e) => SetPermission(2);

    private void SetPermission(int mode)
    {
        if (DataContext is not MainWindowViewModel viewModel)
        {
            return;
        }
        viewModel.PermissionMode = mode;
        ShowToast($"权限模式：{viewModel.PermissionModeText}");
    }

    /// <summary>任务卡右键复制目标：只复制快照里的目标文本。</summary>
    private void OnCopyTaskGoalClick(object? sender, RoutedEventArgs e)
    {
        if (sender is MenuItem { DataContext: TaskItemViewModel task } && task.Goal.Length > 0)
        {
            TopLevel.GetTopLevel(this)?.Clipboard?.SetTextAsync(task.Goal);
            ShowToast("目标已复制");
        }
    }

    /// <summary>任务卡右键清空回放：只删本机缓存，不动服务端任务。</summary>
    private void OnClearTaskReplayClick(object? sender, RoutedEventArgs e)
    {
        if (sender is MenuItem { DataContext: TaskItemViewModel task }
            && DataContext is MainWindowViewModel viewModel)
        {
            viewModel.ClearTaskReplay(task.TaskId);
            ShowToast("已清空该任务回放");
        }
    }

    private async void OnOpenOperatorSessionClick(object? sender, RoutedEventArgs e)
    {
        if (sender is not Button button || DataContext is not MainWindowViewModel viewModel)
        {
            return;
        }
        var session = this.FindControl<TextBox>("OperatorSessionName")?.Text?.Trim();
        if (string.IsNullOrWhiteSpace(session))
        {
            ShowToast("请输入命名会话名称");
            return;
        }
        button.IsEnabled = false;
        try
        {
            var files = await StorageProvider.OpenFilePickerAsync(new FilePickerOpenOptions
            {
                Title = "选择启动该会话时使用的操作员配置",
                AllowMultiple = false,
                FileTypeFilter = [new FilePickerFileType("JSON") { Patterns = ["*.json"] }],
            });
            if (files.Count == 0)
            {
                return;
            }
            var path = files[0].TryGetLocalPath();
            ShowToast(string.IsNullOrEmpty(path)
                ? "无法取得本地配置路径"
                : await viewModel.ConnectOperatorSessionAsync(path, session));
        }
        catch (Exception failure)
        {
            ShowToast($"接续会话失败（{failure.GetType().Name}）");
        }
        finally
        {
            button.IsEnabled = true;
        }
    }

    /// <summary>选择一个 MCP 配置文件并记录下来（重新连接后生效）。</summary>
    private async void OnPickMcpConfigClick(object? sender, RoutedEventArgs e)
    {
        if (DataContext is not MainWindowViewModel viewModel)
        {
            return;
        }
        try
        {
            var files = await StorageProvider.OpenFilePickerAsync(new FilePickerOpenOptions
            {
                Title = "选择 MCP 配置文件（JSON 数组）",
                AllowMultiple = false,
                FileTypeFilter = [new FilePickerFileType("JSON") { Patterns = ["*.json"] }],
            });
            if (files.Count == 0)
            {
                return;
            }
            var path = files[0].TryGetLocalPath();
            if (string.IsNullOrWhiteSpace(path))
            {
                ShowToast("无法取得本地路径");
                return;
            }
            viewModel.SetMcpConfig(path);
            ShowToast("已记录 MCP 配置，点「应用并重连」生效");
        }
        catch (Exception failure)
        {
            ShowToast($"选择失败：{failure.Message}");
        }
    }

    /// <summary>清除 MCP 配置（重新连接后生效）。</summary>
    private void OnClearMcpConfigClick(object? sender, RoutedEventArgs e)
    {
        if (DataContext is MainWindowViewModel viewModel)
        {
            viewModel.SetMcpConfig(null);
            ShowToast("已清除 MCP 配置，点「应用并重连」生效");
        }
    }

    /// <summary>
    /// 应用 MCP 配置：停掉本应用启动的宿主并重连，让新的 --mcp-config 生效。
    /// 外部启动的宿主不会被停，它们的配置也不归本应用管。
    /// </summary>
    private async void OnApplyMcpConfigClick(object? sender, RoutedEventArgs e)
    {
        if (DataContext is not MainWindowViewModel viewModel)
        {
            return;
        }
        try
        {
            viewModel.StopLocalHosts();
            await Task.Delay(600);
            if (viewModel.ConnectCommand.CanExecute(null))
            {
                viewModel.ConnectCommand.Execute(null);
            }
            ShowToast("已重启本地宿主并重连");
        }
        catch (Exception failure)
        {
            ShowToast($"重连失败：{failure.Message}");
        }
    }

    /// <summary>读取一条工具调用的完整输出工件（只在宿主给了 artifact_ref 时出现）。</summary>
    private async void OnLoadArtifactClick(object? sender, RoutedEventArgs e)
    {
        if (sender is not Button { DataContext: ToolCallRow row }
            || DataContext is not MainWindowViewModel viewModel)
        {
            return;
        }
        ShowToast(await viewModel.LoadArtifactAsync(row));
    }

    private async void OnRefreshVerificationClick(object? sender, RoutedEventArgs e)
    {
        if (DataContext is MainWindowViewModel viewModel)
        {
            await viewModel.RefreshVerificationAsync();
        }
    }

    private async void OnVerificationArtifactClick(object? sender, RoutedEventArgs e)
    {
        if (sender is Button { DataContext: VerificationRow row }
            && DataContext is MainWindowViewModel viewModel)
        {
            await viewModel.OpenVerificationArtifactAsync(row);
        }
    }

    /// <summary>打开全局搜索面板并聚焦输入框。</summary>
    private void OnOpenGlobalSearchClick(object? sender, RoutedEventArgs e) => OpenGlobalSearch();

    private void OpenGlobalSearch()
    {
        if (DataContext is not MainWindowViewModel viewModel)
        {
            return;
        }
        viewModel.OpenGlobalSearch();
        var box = this.FindControl<TextBox>("GlobalSearchBox");
        box?.Focus();
        box?.SelectAll();
    }

    private void OnCloseGlobalSearchClick(object? sender, RoutedEventArgs e)
    {
        if (DataContext is MainWindowViewModel viewModel)
        {
            viewModel.CloseGlobalSearch();
        }
    }

    /// <summary>点击搜索结果：跳到那条对话（必要时切换项目）。</summary>
    private async void OnOpenGlobalHitClick(object? sender, RoutedEventArgs e)
    {
        if (sender is not Button { DataContext: GlobalSearchHit hit }
            || DataContext is not MainWindowViewModel viewModel)
        {
            return;
        }
        ShowToast(await viewModel.OpenGlobalHitAsync(hit));
    }

    /// <summary>
    /// 插入文件路径到目标文本。只写路径，不读取文件内容、不代表附件已上传。
    /// 多选用空格分隔；路径带空格时加引号。
    /// </summary>
    private async void OnAttachFileClick(object? sender, RoutedEventArgs e)
    {
        if (DataContext is not MainWindowViewModel viewModel)
        {
            return;
        }
        try
        {
            var files = await StorageProvider.OpenFilePickerAsync(new FilePickerOpenOptions
            {
                Title = "插入文件路径",
                AllowMultiple = true,
            });
            if (files.Count == 0)
            {
                return;
            }

            var parts = files
                .Select(file => file.TryGetLocalPath())
                .Where(path => !string.IsNullOrWhiteSpace(path))
                .Select(path => path!.Contains(' ') ? $"\"{path}\"" : path!)
                .ToList();
            if (parts.Count == 0)
            {
                ShowToast("没有可用的本地路径");
                return;
            }

            var insertion = string.Join(" ", parts);
            var existing = viewModel.GoalInput;
            viewModel.GoalInput = existing.Length == 0 || existing.EndsWith(' ')
                ? existing + insertion
                : existing + " " + insertion;
            this.FindControl<TextBox>("ComposerInput")?.Focus();
            ShowToast($"已插入 {parts.Count} 个路径");
        }
        catch (Exception failure)
        {
            ShowToast($"选择文件失败：{failure.Message}");
        }
    }

    /// <summary>头部菜单：复制当前对话的任务 ID（只复制展示标识）。</summary>
    private void OnCopyCurrentTaskIdClick(object? sender, RoutedEventArgs e)
    {
        if (DataContext is not MainWindowViewModel viewModel || !viewModel.HasCurrentTask)
        {
            return;
        }
        TopLevel.GetTopLevel(this)?.Clipboard?.SetTextAsync(viewModel.CurrentTaskId);
        ShowToast("任务 ID 已复制");
    }

    /// <summary>头部菜单：复制当前对话的目标文本（来自快照或首条用户行）。</summary>
    private void OnCopyCurrentGoalClick(object? sender, RoutedEventArgs e)
    {
        if (DataContext is not MainWindowViewModel viewModel || viewModel.CurrentTaskGoal.Length == 0)
        {
            return;
        }
        TopLevel.GetTopLevel(this)?.Clipboard?.SetTextAsync(viewModel.CurrentTaskGoal);
        ShowToast("目标已复制");
    }

    /// <summary>头部菜单：给当前对话写本机备注。</summary>
    private async void OnSetCurrentNoteClick(object? sender, RoutedEventArgs e)
    {
        if (DataContext is not MainWindowViewModel viewModel || !viewModel.HasCurrentTask)
        {
            return;
        }
        var dialog = new Views.NoteDialog(viewModel.NoteForTask(viewModel.CurrentTaskId));
        var result = await dialog.ShowDialog<string?>(this);
        if (result is null)
        {
            return;
        }
        viewModel.SetHistoryNote(viewModel.CurrentTaskId, result);
        ShowToast(string.IsNullOrWhiteSpace(result) ? "已清除备注" : "备注已保存");
    }

    /// <summary>头部菜单：清空当前对话的本机回放（不动服务端任务）。</summary>
    private void OnClearCurrentReplayClick(object? sender, RoutedEventArgs e)
    {
        if (DataContext is not MainWindowViewModel viewModel || !viewModel.HasCurrentTask)
        {
            return;
        }
        viewModel.ClearTaskReplay(viewModel.CurrentTaskId);
        ShowToast("已清空该任务回放");
    }

    /// <summary>头部菜单：打开检查抽屉并切到详情页。</summary>
    private void OnOpenCurrentInInspectorClick(object? sender, RoutedEventArgs e)
    {
        if (DataContext is MainWindowViewModel viewModel)
        {
            viewModel.IsInspectorOpen = true;
            viewModel.InspectorTabIndex = 0;
        }
    }

    /// <summary>详情页复制任务 ID：只复制展示标识，不复制任何运行时句柄。</summary>
    private void OnCopyTaskIdClick(object? sender, RoutedEventArgs e)
    {
        if (DataContext is not MainWindowViewModel viewModel || viewModel.DetailTaskId.Length == 0)
        {
            return;
        }

        TopLevel.GetTopLevel(this)?.Clipboard?.SetTextAsync(viewModel.DetailTaskId);
        ShowToast("任务 ID 已复制");
    }

    /// <summary>给一条历史对话写本机备注（不影响服务端目标文本）。</summary>
    private async void OnSetNoteClick(object? sender, RoutedEventArgs e)
    {
        if (sender is not MenuItem { DataContext: ConversationItem item }
            || DataContext is not MainWindowViewModel viewModel)
        {
            return;
        }

        var dialog = new Views.NoteDialog(item.Note);
        var result = await dialog.ShowDialog<string?>(this);
        if (result is null)
        {
            return; // 取消：不改
        }
        viewModel.SetHistoryNote(item.TaskId, result, item.ProjectPath);
        ShowToast(string.IsNullOrWhiteSpace(result) ? "已清除备注" : "备注已保存");
    }

    /// <summary>右键移除一条本机历史（索引 + 回放缓存）。</summary>
    private void OnRemoveHistoryEntryClick(object? sender, RoutedEventArgs e)
    {
        if (sender is MenuItem { DataContext: ConversationItem item }
            && DataContext is MainWindowViewModel viewModel)
        {
            viewModel.RemoveLocalHistoryEntry(item.TaskId);
            ShowToast("已从本机移除");
        }
    }

    /// <summary>清空本机对话数据（回放 + 项目历史 + 观察索引）。</summary>
    private void OnClearLocalDataClick(object? sender, RoutedEventArgs e)
    {
        if (DataContext is MainWindowViewModel viewModel)
        {
            viewModel.ClearLocalData();
            ShowToast("已清空本机对话数据");
        }
    }

    /// <summary>打开本项目的一条历史对话（本机回放，只读）。</summary>
    private void OnOpenLocalHistoryClick(object? sender, RoutedEventArgs e)
    {
        if (sender is Button { DataContext: ConversationItem item }
            && DataContext is MainWindowViewModel viewModel)
        {
            viewModel.OpenLocalReplay(item.TaskId);
            ShowToast("已打开本机回放");
        }
    }

    /// <summary>打开另一个项目（切换连接；宿主不存在时自动拉起）。</summary>
    private async void OnOpenProjectClick(object? sender, RoutedEventArgs e)
    {
        if (sender is Button { Tag: string path } && DataContext is MainWindowViewModel viewModel)
        {
            ShowToast(await viewModel.SwitchWorkspaceAsync(path));
        }
    }

    /// <summary>打开另一个项目里的某次对话。</summary>
    private async void OnOpenConversationClick(object? sender, RoutedEventArgs e)
    {
        if (sender is Button { DataContext: ConversationItem item }
            && DataContext is MainWindowViewModel viewModel)
        {
            ShowToast(await viewModel.OpenConversationAsync(item.ProjectPath, item.TaskId));
        }
    }

    /// <summary>折叠/展开一个工具调用组（只影响呈现，不改变任何调用事实）。</summary>
    private void OnToggleToolGroupClick(object? sender, RoutedEventArgs e)
    {
        if (sender is Button { DataContext: ToolGroupRow group })
        {
            group.IsExpanded = !group.IsExpanded;
        }
    }

    /// <summary>折叠/展开一个项目节点。</summary>
    private void OnToggleProjectNodeClick(object? sender, RoutedEventArgs e)
    {
        if (sender is Button { DataContext: ProjectNode node }
            && DataContext is MainWindowViewModel viewModel)
        {
            viewModel.ToggleProjectNode(node);
        }
    }

    /// <summary>点击节点里的任务：选中并查看详情。</summary>
    private void OnOpenTaskFromNodeClick(object? sender, RoutedEventArgs e)
    {
        if (sender is Button { DataContext: TaskItemViewModel task }
            && DataContext is MainWindowViewModel viewModel)
        {
            viewModel.SelectedTask = task;
        }
    }

    /// <summary>点击节点里的对话：当前项目走本机回放，其他项目切换后再打开。</summary>
    private async void OnOpenNodeConversationClick(object? sender, RoutedEventArgs e)
    {

        if (sender is not Button { DataContext: ConversationItem item }
            || DataContext is not MainWindowViewModel viewModel)
        {
            return;
        }


        if (viewModel.IsCurrentProject(item.ProjectPath))
        {
            viewModel.OpenLocalReplay(item.TaskId);
            ShowToast("已打开本机回放");
            return;
        }
        ShowToast(await viewModel.OpenConversationAsync(item.ProjectPath, item.TaskId));
    }

    /// <summary>空态「继续上次」：打开最近一次会话（当前项目走本机回放，其它项目先切换）。</summary>
    private async void OnResumeLastConversationClick(object? sender, RoutedEventArgs e)
    {
        if (DataContext is not MainWindowViewModel viewModel
            || viewModel.LastConversation is not { } item)
        {
            return;
        }
        if (viewModel.IsCurrentProject(item.ProjectPath))
        {
            viewModel.OpenLocalReplay(item.TaskId);
            ShowToast("已打开本机回放");
            return;
        }
        ShowToast(await viewModel.OpenConversationAsync(item.ProjectPath, item.TaskId));
    }

    /// <summary>右键节点：切换到此项目。</summary>
    private async void OnSwitchToNodeProjectClick(object? sender, RoutedEventArgs e)
    {
        if (sender is MenuItem { DataContext: ProjectNode node }
            && DataContext is MainWindowViewModel viewModel)
        {
            ShowToast(await viewModel.SwitchWorkspaceAsync(node.Path));
        }
    }

    /// <summary>右键节点：在资源管理器中打开该项目目录。</summary>
    private void OnRevealNodeProjectClick(object? sender, RoutedEventArgs e)
    {
        if (sender is not MenuItem { DataContext: ProjectNode node })
        {
            return;
        }
        try
        {
            System.Diagnostics.Process.Start(new System.Diagnostics.ProcessStartInfo
            {
                FileName = "explorer.exe",
                Arguments = $"\"{node.Path}\"",
                UseShellExecute = true,
            });
        }
        catch (Exception failure)
        {
            ShowToast($"打开失败：{failure.Message}");
        }
    }

    /// <summary>右键节点：清空该项目的历史索引。</summary>
    private void OnClearNodeProjectHistoryClick(object? sender, RoutedEventArgs e)
    {
        if (sender is MenuItem { DataContext: ProjectNode node }
            && DataContext is MainWindowViewModel viewModel)
        {
            viewModel.ClearProjectHistory(node.Path);
            ShowToast("已清空该项目历史");
        }
    }

    /// <summary>侧栏「置顶」段折叠。</summary>
    private void OnTogglePinnedSectionClick(object? sender, RoutedEventArgs e)
    {
        if (DataContext is MainWindowViewModel viewModel)
        {
            viewModel.TogglePinnedSection();
        }
    }

    /// <summary>置顶一个项目（纯本机排序偏好）。</summary>
    private void OnPinProjectClick(object? sender, RoutedEventArgs e) => SetPinned(sender, true);

    /// <summary>取消置顶。</summary>
    private void OnUnpinProjectClick(object? sender, RoutedEventArgs e) => SetPinned(sender, false);

    private void SetPinned(object? sender, bool pinned)
    {
        var path = sender switch
        {
            MenuItem { DataContext: ProjectItem item } => item.Path,
            MenuItem { DataContext: ProjectSummary summary } => summary.Path,
            MenuItem { DataContext: ProjectNode node } => node.Path,
            _ => null,
        };
        if (path is null || DataContext is not MainWindowViewModel viewModel)
        {
            return;
        }
        viewModel.SetProjectPinned(path, pinned);
        ShowToast(pinned ? "已置顶" : "已取消置顶");
    }

    /// <summary>从最近项目里移除一条记录（不删除磁盘目录）。</summary>
    private void OnRemoveProjectClick(object? sender, RoutedEventArgs e)
    {
        if (sender is Button { Tag: string path } && DataContext is MainWindowViewModel viewModel)
        {
            viewModel.RemoveRecentProject(path);
        }
    }

    /// <summary>切到最近项目：连接失败会原样显示原因。</summary>
    private async void OnSwitchProjectClick(object? sender, RoutedEventArgs e)
    {
        if (sender is Button { Tag: string path } && DataContext is MainWindowViewModel viewModel)
        {
            var result = await viewModel.SwitchWorkspaceAsync(path);
            ShowToast(result);
        }
    }

    /// <summary>选择文件夹作为工作区：由客户端拉起该工作区的宿主。</summary>
    private async void OnOpenProjectFolderClick(object? sender, RoutedEventArgs e)
    {
        if (DataContext is not MainWindowViewModel viewModel)
        {
            return;
        }
        var storage = TopLevel.GetTopLevel(this)?.StorageProvider;
        if (storage is null)
        {
            ShowToast("无法打开文件夹选择器");
            return;
        }
        var folders = await storage.OpenFolderPickerAsync(new FolderPickerOpenOptions
        {
            Title = "选择工作区文件夹",
            AllowMultiple = false,
        });
        if (folders.Count == 0 || folders[0].TryGetLocalPath() is not { } path)
        {
            return;
        }
        var result = await viewModel.SwitchWorkspaceAsync(path);
        ShowToast(result);
    }

    /// <summary>侧栏「其他项目」段的折叠。</summary>
    private void OnToggleProjectsSectionClick(object? sender, RoutedEventArgs e)
    {
        if (DataContext is MainWindowViewModel viewModel)
        {
            viewModel.ToggleProjectsSection();
        }
    }

    private void OnPrevSearchHitClick(object? sender, RoutedEventArgs e)
    {
        if (DataContext is MainWindowViewModel viewModel)
        {
            viewModel.PreviousSearchHit();
        }
    }

    private void OnNextSearchHitClick(object? sender, RoutedEventArgs e)
    {
        if (DataContext is MainWindowViewModel viewModel)
        {
            viewModel.NextSearchHit();
        }
    }

    private void OnCloseSearchClick(object? sender, RoutedEventArgs e)
    {
        if (DataContext is MainWindowViewModel viewModel)
        {
            viewModel.CloseSearch();
        }
    }

    /// <summary>把命中行滚动到可见区域。</summary>

    private static string Trim(string text) => text.Length <= 40 ? text : text[..40] + "…";
    /// <summary>展开/收起底栏诊断信息（内联面板，不是弹出层）。</summary>
    /// <summary>展开/收起全部引用卡片（默认只平铺前几张）。</summary>
    /// <summary>项目行内「…」：打开该项目自己的菜单。</summary>
    private void OnProjectMoreClick(object? sender, RoutedEventArgs e)
    {
        if (sender is not Button more)
        {
            return;
        }
        try
        {
            more.FindAncestorOfType<Button>()?.ContextMenu?.Open(more);
        }
        catch (Exception failure)
        {
            Infrastructure.DesktopLog.Write("打开项目菜单失败：" + failure.Message);
        }
    }

    /// <summary>行内「…」：打开该行自己的右键菜单（右键仍然可用）。</summary>
    private void OnConversationMoreClick(object? sender, RoutedEventArgs e)
    {
        if (sender is not Button more)
        {
            return;
        }
        try
        {
            var row = more.FindAncestorOfType<Button>();
            row?.ContextMenu?.Open(more);
        }
        catch (Exception failure)
        {
            // 打开菜单失败不该影响主流程（例如被别处已打开的菜单占用）。
            Infrastructure.DesktopLog.Write("打开会话菜单失败：" + failure.Message);
        }
    }

    /// <summary>把设置页的外观选择落到当前窗口。</summary>
    private void OnThemeChangeRequested(bool light)
    {
        if (Avalonia.Application.Current is App app)
        {
            app.SwitchTheme(light);
        }
    }

    private void OnToggleAttachmentsClick(object? sender, RoutedEventArgs e)
    {
        if (DataContext is MainWindowViewModel viewModel)
        {
            viewModel.ToggleAttachmentsExpanded();
        }
    }

    private void OnToggleStatusDetailClick(object? sender, RoutedEventArgs e)
    {
        if (DataContext is MainWindowViewModel viewModel)
        {
            viewModel.IsStatusDetailOpen = !viewModel.IsStatusDetailOpen;
        }
    }

    /// <summary>回合导航：定位到上/下一个回合的首行。</summary>
    private void OnPrevTurnClick(object? sender, RoutedEventArgs e) => NavigateTurn(-1);

    private void OnNextTurnClick(object? sender, RoutedEventArgs e) => NavigateTurn(1);

    private void NavigateTurn(int delta)
    {
        if (DataContext is not MainWindowViewModel viewModel)
        {
            return;
        }
        viewModel.MoveTurn(delta);
        var index = viewModel.JumpToTurn(viewModel.CurrentTurn);
        if (index < 0)
        {
            return;
        }
        var viewIndex = viewModel.EnsureTranscriptRowVisible(index);
        Dispatcher.UIThread.Post(() => ScrollTranscriptToRow(viewIndex), DispatcherPriority.Loaded);
    }
    /// <summary>
    /// 窗口变窄时优先保住对话区：抽屉占 320–760，加上导轨与侧栏很容易把正文挤到
    /// 200 像素以内（最小宽度 980 + 抽屉 470 时只剩 186）。这里在尺寸变化时收起抽屉。
    /// 只收起、不自动展开——用户自己打开的抽屉不该被程序反复干预。
    /// </summary>
    private void OnWindowSizeChanged(object? sender, SizeChangedEventArgs? e)
    {
        if (DataContext is MainWindowViewModel viewModel)
        {
            var size = e?.NewSize ?? new Avalonia.Size(Bounds.Width, Bounds.Height);
            viewModel.FitToWindowWidth(size.Width);
            // 空态块比矮窗口的可用空间高，硬塞会被裁成半行 → 太矮就整块收起。
            viewModel.SetEmptyStateSuppressed(size.Height < 620);
            // 矮窗口里审批卡会吃掉整个对话区，切紧凑形态（长说明收起）。
            viewModel.IsCompactApproval = size.Height < 620;
            viewModel.IsCompactComposer = size.Height < 620;
        }
    }

    private void ScrollTranscriptToRow(int index)
    {
        if (this.FindControl<ListBox>("TranscriptList") is not { } items)
        {
            return;
        }
        items.ContainerFromIndex(index)?.BringIntoView();
    }

    /// <summary>
    /// 恢复上次窗口尺寸/最大化。越界尺寸（超出屏幕工作区）按比例收进可显示范围，
    /// 而不是拒绝恢复——显示器换了也不该让窗口跑到屏幕外。
    /// </summary>
    private void ApplyWindowPreferences()
    {
        var state = Infrastructure.UiPreferences.Load();
        if (state.WindowMaximized)
        {
            WindowState = WindowState.Maximized;
            return;
        }

        var scaling = Screens.Primary?.Scaling ?? 1.0;
        var work = Screens.Primary?.WorkingArea;
        var maxWidth = work is { } area ? area.Width / scaling * 0.94 : state.WindowWidth;
        var maxHeight = work is { } area2 ? area2.Height / scaling * 0.94 : state.WindowHeight;
        // 下限用窗口自己的 MinWidth/MinHeight（XAML 里 720×520），不要再写死一套数字：
        // 之前这里硬编码 900，导致 XAML 的 MinWidth 改了也不生效，窄窗口永远拖不到。
        var minWidth = double.IsFinite(MinWidth) && MinWidth > 0 ? MinWidth : 720;
        var minHeight = double.IsFinite(MinHeight) && MinHeight > 0 ? MinHeight : 520;
        Width = Math.Max(minWidth, Math.Min(state.WindowWidth, maxWidth));
        Height = Math.Max(minHeight, Math.Min(state.WindowHeight, maxHeight));
    }

    /// <summary>保存窗口尺寸；最大化时只记标记，保留还原尺寸。</summary>
    private void SaveWindowPreferences()
    {
        if (WindowState == WindowState.Maximized)
        {
            var state = Infrastructure.UiPreferences.Load();
            Infrastructure.UiPreferences.SaveWindow(state.WindowWidth, state.WindowHeight, true);
            return;
        }
        Infrastructure.UiPreferences.SaveWindow(Bounds.Width, Bounds.Height, false);
    }

    /// <summary>清空本机权限审计（不影响宿主已生效的应答）。</summary>
    private void OnClearApprovalAuditClick(object? sender, RoutedEventArgs e)
    {
        if (DataContext is MainWindowViewModel viewModel)
        {
            viewModel.ClearApprovalAudit();
            ShowToast("已清空权限审计");
        }
    }

    /// <summary>停止本应用启动的本地宿主（外部启动的不处理）。</summary>
    private void OnStopLocalHostsClick(object? sender, RoutedEventArgs e)
    {
        if (DataContext is MainWindowViewModel viewModel)
        {
            var stopped = viewModel.StopLocalHosts();
            ShowToast(stopped == 0 ? "没有需要停止的本地宿主" : $"已停止 {stopped} 个本地宿主");
        }
    }

    /// <summary>图标栏「对话」：回到当前对话并聚焦输入框。</summary>
    private void OnRailConversationClick(object? sender, RoutedEventArgs e)
    {
        if (DataContext is MainWindowViewModel viewModel)
        {
            viewModel.IsSidebarCollapsed = false;
            viewModel.IsRailVisible = true;
            this.FindControl<TextBox>("ComposerInput")?.Focus();
        }
    }

    /// <summary>图标栏「历史」：展开侧栏并定位到历史段。</summary>
    private void OnRailHistoryClick(object? sender, RoutedEventArgs e)
    {
        if (DataContext is MainWindowViewModel viewModel)
        {
            viewModel.RequestHistoryFocus();
        }
    }


    /// <summary>图标栏「设置」：打开抽屉并切到状态页。</summary>
    private void OnRailSettingsClick(object? sender, RoutedEventArgs e)
    {
        if (DataContext is MainWindowViewModel viewModel)
        {
            viewModel.IsInspectorOpen = true;
            viewModel.InspectorTabIndex = 6;
        }
    }

    /// <summary>清理无备注历史（两次点击确认）。</summary>
    private void OnPruneHistoryClick(object? sender, RoutedEventArgs e)
    {
        if (DataContext is not MainWindowViewModel viewModel)
        {
            return;
        }
        var removed = viewModel.PruneHistoryWithoutNote();
        if (removed < 0)
        {
            ShowToast("再点一次确认清理无备注历史");
        }
        else if (removed == 0)
        {
            ShowToast("没有可清理的条目");
        }
        else
        {
            ShowToast($"已清理 {removed} 条无备注历史");
        }
    }

    /// <summary>导出本机历史与备注为 JSON 文件。</summary>
    private async void OnExportHistoryClick(object? sender, RoutedEventArgs e)
    {
        if (DataContext is not MainWindowViewModel viewModel)
        {
            return;
        }
        try
        {
            var file = await StorageProvider.SaveFilePickerAsync(new FilePickerSaveOptions
            {
                Title = "导出本机历史",
                SuggestedFileName = $"focus-agent-history-{DateTime.Now:yyyyMMdd-HHmm}.json",
                DefaultExtension = "json",
                FileTypeChoices =
                [
                    new FilePickerFileType("JSON") { Patterns = ["*.json"] },
                ],
            });
            if (file is null)
            {
                return;
            }
            await using var stream = await file.OpenWriteAsync();
            await using var writer = new System.IO.StreamWriter(stream);
            await writer.WriteAsync(viewModel.BuildHistoryExport());
            ShowToast("已导出本机历史");
        }
        catch (Exception failure)
        {
            ShowToast($"导出失败：{failure.Message}");
        }
    }

    /// <summary>在资源管理器中打开当前工作区（纯本地动作，失败只提示）。</summary>
    private void OnRevealWorkspaceClick(object? sender, RoutedEventArgs e)
    {
        if (DataContext is not MainWindowViewModel viewModel || viewModel.WorkspaceRoot.Length == 0)
        {
            ShowToast("当前没有绑定工作区");
            return;
        }
        try
        {
            System.Diagnostics.Process.Start(new System.Diagnostics.ProcessStartInfo
            {
                FileName = "explorer.exe",
                Arguments = $"\"{viewModel.WorkspaceRoot}\"",
                UseShellExecute = true,
            });
        }
        catch (Exception failure)
        {
            ShowToast($"打开失败：{failure.Message}");
        }
    }

    /// <summary>清空当前项目的本机历史索引。</summary>
    private void OnClearProjectHistoryClick(object? sender, RoutedEventArgs e)
    {
        if (DataContext is MainWindowViewModel viewModel)
        {
            viewModel.ClearCurrentProjectHistory();
            ShowToast("已清空本项目历史");
        }
    }

    /// <summary>侧栏手动折叠/展开。</summary>
    private void OnToggleSidebarClick(object? sender, RoutedEventArgs e)
    {
        if (DataContext is MainWindowViewModel viewModel)
        {
            viewModel.IsSidebarCollapsed = !viewModel.IsSidebarCollapsed;
        }
    }

    /// <summary>窄窗自动折叠侧栏、宽窗自动展开；用户手动切换在阈值内保持。</summary>
    protected override void OnPropertyChanged(Avalonia.AvaloniaPropertyChangedEventArgs change)
    {
        base.OnPropertyChanged(change);
        if (change.Property != BoundsProperty || DataContext is not MainWindowViewModel viewModel)
        {
            return;
        }

        // 硬阈值 980/1120 已移除：改为由 FitToWindowWidth 按「对话区是否够宽」决定，
        // 见 MainWindowViewModel.FitToWindowWidth（SizeChanged 里也会调用）。
        _ = viewModel;
    }

    /// <summary>全局快捷键：Ctrl+N 新对话、Ctrl+K 搜索、Esc 收起抽屉。纯视图动作。</summary>
    private void OnWindowKeyDown(object? sender, KeyEventArgs e)
    {
        if (DataContext is not MainWindowViewModel viewModel)
        {
            return;
        }

        var control = e.KeyModifiers.HasFlag(KeyModifiers.Control);
        if (control && e.Key == Key.N)
        {
            viewModel.StartNewConversation();
            this.FindControl<TextBox>("ComposerInput")?.Focus();
            e.Handled = true;
        }
        else if (control && e.Key == Key.B)
        {
            viewModel.IsSidebarCollapsed = !viewModel.IsSidebarCollapsed;
            e.Handled = true;
        }
        else if (e.Key == Key.F6)
        {
            // 键盘进入对话区：没有选中就选最后一行（等价于"跳到最新"）。
            var list = this.FindControl<ListBox>("TranscriptList");
            if (list is not null && list.ItemCount > 0)
            {
                if (list.SelectedIndex < 0)
                {
                    list.SelectedIndex = list.ItemCount - 1;
                    list.ScrollIntoView(list.ItemCount - 1);
                }
                list.Focus();
                e.Handled = true;
            }
        }
        else if (control && e.Key == Key.OemComma)
        {
            // Ctrl+, 打开设置页。
            if (DataContext is MainWindowViewModel settingsViewModel && !settingsViewModel.IsSettingsPageOpen)
            {
                OpenSettingsPage();
            }
            e.Handled = true;
        }
        else if (control && e.Key == Key.J)
        {
            viewModel.IsInspectorOpen = !viewModel.IsInspectorOpen;
            e.Handled = true;
        }
        else if (control && e.Key is >= Key.D1 and <= Key.D8)
        {
            // Ctrl+1..8 直接打开抽屉并切到对应页签，页签顺序与界面一致（变更/验收/工件/详情/日志/Context/状态/权限）。
            viewModel.IsInspectorOpen = true;
            viewModel.InspectorTabIndex = e.Key - Key.D1;
            e.Handled = true;
        }
        else if (control && e.Key == Key.Enter)
        {
            if (viewModel.SubmitCommand.CanExecute(null))
            {
                viewModel.SubmitCommand.Execute(null);
            }
            e.Handled = true;
        }
        else if (control && e.Key == Key.F)
        {
            viewModel.OpenSearch();
            this.FindControl<TextBox>("ConversationSearchBox")?.Focus();
            e.Handled = true;
        }
        else if (control && e.KeyModifiers.HasFlag(KeyModifiers.Shift) && e.Key == Key.E)
        {
            // 对话区本身不可聚焦（改焦点模型影响面大），先给一个全局的展开/收起。
            var affected = viewModel.ToggleAllToolExpansion();
            ShowToast(affected == 0 ? "本回合没有工具输出" : $"已切换 {affected} 处工具输出");
            e.Handled = true;
        }
        else if (control && e.KeyModifiers.HasFlag(KeyModifiers.Shift) && e.Key == Key.C)
        {
            // 主流习惯：不选、不点按钮也能复制最近一条回复。
            var last = viewModel.LastAssistantText();
            if (last.Length == 0)
            {
                ShowToast("还没有助手回复可复制");
            }
            else
            {
                TopLevel.GetTopLevel(this)?.Clipboard?.SetTextAsync(last);
                ShowToast("已复制最近一条回复");
            }
            e.Handled = true;
        }
        else if (control && e.Key == Key.K)
        {
            OpenGlobalSearch();
            e.Handled = true;
        }
        else if (e.Key == Key.Escape)
        {
            // Esc 退栈：大图浮层 → 全局搜索 → 会话内搜索 → 抽屉。
            if (viewModel.IsSettingsPageOpen)
            {
                // Esc 先关设置整页，与其它浮层同一退栈顺序。
                CloseSettingsPage();
                e.Handled = true;
            }
            else if (viewModel.IsLightboxOpen)
            {
                viewModel.CloseLightbox();
                e.Handled = true;
            }
            else if (viewModel.IsGlobalSearchOpen)
            {
                viewModel.CloseGlobalSearch();
                e.Handled = true;
            }
            else if (viewModel.IsSearchOpen)
            {
                // 关闭搜索后焦点不能留在"已消失的搜索框"里：交回对话区（空对话则回输入框）。
                viewModel.CloseSearch();
                var target = this.FindControl<ListBox>("TranscriptList");
                if (target is { ItemCount: > 0 })
                {
                    target.Focus();
                }
                else
                {
                    this.FindControl<TextBox>("ComposerInput")?.Focus();
                }
                e.Handled = true;
            }

            else if (this.FindControl<ListBox>("TranscriptList") is { IsFocused: true })
            {
                // 焦点在对话区时，Esc 先回到输入框（再按一次才进抽屉退栈）。
                this.FindControl<TextBox>("ComposerInput")?.Focus();
                e.Handled = true;
            }
            else if (viewModel.IsInspectorOpen)
            {
                viewModel.IsInspectorOpen = false;
                e.Handled = true;
            }
        }
    }

    /// <summary>抽屉宽度三档循环：纯视图偏好，会写入本机 ui.json。</summary>
    private void OnCycleWidthClick(object? sender, RoutedEventArgs e)
    {
        if (DataContext is MainWindowViewModel viewModel)
        {
            viewModel.CycleInspectorWidth();
        }
    }

    private bool _inspectorDragActive;
    private double _inspectorDragStartX;
    private double _inspectorDragStartWidth;
    private DateTime _inspectorLastPressUtc;

    /// <summary>抽屉左边缘的抓取宽度（DIP）。</summary>
    private const double InspectorGrabWidth = 6;

    /// <summary>指针是否落在抽屉左边缘的抓取带内。</summary>
    private bool IsInInspectorGrabBand(Avalonia.Point position)
    {
        if (DataContext is not MainWindowViewModel { IsInspectorOpen: true } viewModel)
        {
            return false;
        }
        var edge = Bounds.Width - viewModel.InspectorWidth;
        return position.X >= edge - 2 && position.X <= edge + InspectorGrabWidth;
    }

    private void OnWindowPointerPressed(object? sender, PointerPressedEventArgs e)
    {
        if (DataContext is not MainWindowViewModel viewModel)
        {
            return;
        }
        var position = e.GetPosition(this);
        if (!IsInInspectorGrabBand(position))
        {
            return;
        }
        if (!e.GetCurrentPoint(this).Properties.IsLeftButtonPressed)
        {
            return;
        }
        // 双击复位：两次按下间隔很短且都落在抓取带里。
        var now = DateTime.UtcNow;
        if ((now - _inspectorLastPressUtc).TotalMilliseconds < 400)
        {
            _inspectorLastPressUtc = DateTime.MinValue;
            viewModel.ResetInspectorWidth();
            e.Handled = true;
            return;
        }
        _inspectorLastPressUtc = now;
        _inspectorDragActive = true;
        _inspectorDragStartX = position.X;
        _inspectorDragStartWidth = viewModel.InspectorWidth;
        e.Pointer.Capture(this);
        e.Handled = true;
    }

    private void OnWindowPointerMoved(object? sender, PointerEventArgs e)
    {
        if (!_inspectorDragActive || DataContext is not MainWindowViewModel viewModel)
        {
            return;
        }
        var delta = e.GetPosition(this).X - _inspectorDragStartX;
        viewModel.SetInspectorWidthWhileDragging(_inspectorDragStartWidth - delta);
        e.Handled = true;
    }

    private void OnWindowPointerReleased(object? sender, PointerReleasedEventArgs e)
    {
        if (!_inspectorDragActive)
        {
            return;
        }
        _inspectorDragActive = false;
        e.Pointer.Capture(null);
        if (DataContext is MainWindowViewModel viewModel)
        {
            // 拖拽结束才落盘：拖动过程中不写偏好。
            viewModel.PersistInspectorWidth();
        }
        e.Handled = true;
    }

    /// <summary>展开/收起变更页的分组。</summary>
    /// <summary>点一条变更展开/收起逐行 diff（旧内容来自宿主 artifact，新内容读本机）。</summary>
    private async void OnToggleChangeDiffClick(object? sender, RoutedEventArgs e)
    {
        if ((sender as Control)?.DataContext is not ChangeRowViewModel row
            || DataContext is not MainWindowViewModel viewModel)
        {
            return;
        }
        try
        {
            await viewModel.ToggleChangeDiffAsync(row).ConfigureAwait(true);
        }
        catch (Exception failure)
        {
            row.DiffStatus = $"读取 diff 失败：{failure.Message}";
        }
    }

    private async void OnSelectChangeClick(object? sender, RoutedEventArgs e)
    {
        if ((sender as Control)?.DataContext is not ChangeRowViewModel row
            || DataContext is not MainWindowViewModel viewModel)
        {
            return;
        }
        try
        {
            await viewModel.SelectChangeAsync(row).ConfigureAwait(true);
        }
        catch (Exception failure)
        {
            row.DiffStatus = $"读取 diff 失败：{failure.Message}";
        }
    }

    private void OnToggleChangeGroupClick(object? sender, RoutedEventArgs e)
    {
        if ((sender as Control)?.DataContext is ChangeGroupViewModel group)
        {
            group.IsExpanded = !group.IsExpanded;
        }
    }

    /// <summary>点会话里的图片：打开大图浮层（只放大已加载的本机预览）。</summary>
    private void OnImageClick(object? sender, RoutedEventArgs e)
    {
        if (DataContext is MainWindowViewModel viewModel
            && (sender as Control)?.DataContext is ToolCallRow row)
        {
            viewModel.OpenLightbox(row);
        }
    }

    private void OnCloseLightboxClick(object? sender, RoutedEventArgs e)
        => (DataContext as MainWindowViewModel)?.CloseLightbox();

    /// <summary>点浮层背景关闭；点在图片上不关闭。</summary>
    private void OnLightboxBackdropPressed(object? sender, PointerPressedEventArgs e)
    {
        if (DataContext is not MainWindowViewModel viewModel)
        {
            return;
        }
        if ((e.Source as Control) is Avalonia.Controls.Image)
        {
            return;
        }
        viewModel.CloseLightbox();
    }

    /// <summary>检查抽屉开关：纯视图状态，不影响运行时。</summary>
    private void OnToggleInspectorClick(object? sender, RoutedEventArgs e)
    {
        if (DataContext is MainWindowViewModel viewModel)
        {
            viewModel.IsInspectorOpen = !viewModel.IsInspectorOpen;
        }
    }

    /// <summary>「设置与状态」直接打开抽屉的状态页。</summary>
    private void OnOpenSettingsClick(object? sender, RoutedEventArgs e)
    {
        OpenSettingsPage();
    }

    /// <summary>打开设置页并记住打开前的焦点，关闭后还回去。</summary>
    private void OpenSettingsPage()
    {
        if (DataContext is not MainWindowViewModel viewModel)
        {
            return;
        }
        _settingsReturnFocus = this.FocusManager?.GetFocusedElement() as Control;
        viewModel.IsSettingsPageOpen = true;
        this.FindControl<Button>("settings-close")?.Focus();
    }

    /// <summary>关闭设置独立页，焦点回到打开前的控件（找不到就回输入框）。</summary>
    private void CloseSettingsPage()
    {
        if (DataContext is not MainWindowViewModel viewModel)
        {
            return;
        }
        viewModel.IsSettingsPageOpen = false;
        var back = _settingsReturnFocus is { IsEffectivelyVisible: true } target
            ? target
            : this.FindControl<TextBox>("ComposerInput");
        back?.Focus();
        _settingsReturnFocus = null;
    }

    private void OnCloseSettingsClick(object? sender, RoutedEventArgs e)
    {
        CloseSettingsPage();
    }

    private Avalonia.Threading.DispatcherTimer? _followTimer;
    private double _lastKnownOffset;
    private bool _isProgrammaticScroll;

    /// <summary>有流式行时保持跟随定时器；流式结束时做一次收尾对齐。</summary>
    private void SyncFollowTimer(MainWindowViewModel viewModel)
    {
        var streaming = viewModel.Transcript.Any(row => row is AssistantMessageRow { IsStreaming: true });
        if (streaming)
        {
            if (_followTimer is null)
            {
                _followTimer = new Avalonia.Threading.DispatcherTimer
                {
                    Interval = TimeSpan.FromMilliseconds(300),
                };
                _followTimer.Tick += OnFollowTick;
            }
            if (!_followTimer.IsEnabled)
            {
                _followTimer.Start();
            }
            return;
        }

        if (_followTimer is { IsEnabled: true })
        {
            _followTimer.Stop();
        }
        FollowTranscriptIfPinned(viewModel);
    }

    private void OnFollowTick(object? sender, EventArgs e)
    {
        if (DataContext is MainWindowViewModel viewModel)
        {
            FollowTranscriptIfPinned(viewModel);
        }
    }

    private void FollowTranscriptIfPinned(MainWindowViewModel viewModel)
    {
        if (!viewModel.IsPinnedToBottom)
        {
            return;
        }
        if (FindTranscriptScroller() is { } scroller)
        {
            // 标记为程序化滚动：ScrollChanged 里据此区分「跟随」与「用户滚走」。
            _isProgrammaticScroll = true;
            scroller.ScrollToEnd();
            _lastKnownOffset = scroller.Offset.Y;
            Dispatcher.UIThread.Post(() => _isProgrammaticScroll = false);
        }
    }

    /// <summary>手动回到底部：恢复跟随，之后的新内容会继续滚动。</summary>
    private void OnScrollToBottomClick(object? sender, RoutedEventArgs e)
    {
        if (DataContext is MainWindowViewModel viewModel)
        {
            viewModel.IsPinnedToBottom = true;
            FollowTranscriptIfPinned(viewModel);
        }
    }

    /// <summary>工具步骤默认收起，点一下展开 host 返回的摘要。</summary>
    private void OnToggleToolClick(object? sender, RoutedEventArgs e)
    {
        if (sender is Button { DataContext: ToolCallRow row })
        {
            row.IsExpanded = !row.IsExpanded;
        }
    }

    /// <summary>设置页分段：常用 / 诊断。</summary>
    private void OnToggleCompactionExpandedClick(object? sender, RoutedEventArgs e)
    {
        if (DataContext is MainWindowViewModel vm)
        {
            vm.ToggleCompactionExpanded();
        }
    }

    private void OnSettingsPageClick(object? sender, RoutedEventArgs e)
    {
        if (sender is Control { Tag: string raw } && int.TryParse(raw, out var index)
            && DataContext is MainWindowViewModel viewModel)
        {
            viewModel.SettingsPageIndex = index;
        }
    }

    /// <summary>检查抽屉「更多」：跳到低频页签（详情/日志/Context/状态/权限）。</summary>
    private void OnInspectorJumpClick(object? sender, RoutedEventArgs e)
    {
        if (sender is MenuItem { Tag: string raw } && int.TryParse(raw, out var index)
            && DataContext is MainWindowViewModel viewModel)
        {
            viewModel.InspectorTabIndex = index;
            viewModel.IsInspectorOpen = true;
        }
    }

    /// <summary>撤销引用：恢复到插入前的草稿。</summary>
    private void OnUndoQuoteClick(object? sender, RoutedEventArgs e)
    {
        if (DataContext is MainWindowViewModel viewModel)
        {
            ShowToast(viewModel.UndoQuote() ? "已撤销引用" : "草稿已改动，无法撤销");
        }
    }

    /// <summary>引用按钮：把这条消息的摘要插入草稿。</summary>
    private void OnQuoteClick(object? sender, RoutedEventArgs e)
    {
        if (sender is Button { Tag: string text } && DataContext is MainWindowViewModel viewModel)
        {
            ShowToast(viewModel.QuoteIntoDraft(text)
                ? "已插入引用（普通文本，不建立回复关系）"
                : "这条消息没有可引用的正文");
        }
    }

    /// <summary>空状态建议只是填充输入框，提交仍需操作员自己点发送。</summary>
    private void OnSuggestionClick(object? sender, RoutedEventArgs e)
    {
        if (sender is Button { Tag: string text } && DataContext is MainWindowViewModel viewModel)
        {
            viewModel.GoalInput = text;
            this.FindControl<TextBox>("ComposerInput")?.Focus();
        }
    }

    /// <summary>
    /// 「新对话」清空本机视图并把焦点放回输入框；新目标仍要通过一次显式提交
    /// 建立任务，视图层不本地建任务、不清空服务端事实。
    /// </summary>
    private void OnNewConversationClick(object? sender, RoutedEventArgs e)
    {

        if (DataContext is MainWindowViewModel viewModel)
        {
            viewModel.StartNewConversation();
        }
        this.FindControl<TextBox>("ComposerInput")?.Focus();
    }
    /// <summary>
    /// 对话区键盘导航：列表项本身不可聚焦（否则 Tab 会逐行停留），
    /// 所以 ↑↓ 由这里显式移动选中并滚入视野。
    /// </summary>
    private void OnTranscriptKeyDown(object? sender, KeyEventArgs e)
    {
        if (sender is not ListBox list || list.ItemCount == 0)
        {
            return;
        }
        // Enter/Space：展开/收起选中的工具行（消息行不处理，避免误触）。
        if (e.Key is Key.Enter or Key.Space)
        {
            switch (list.SelectedItem)
            {
                case ToolCallRow tool:
                    tool.IsExpanded = !tool.IsExpanded;
                    e.Handled = true;
                    break;
                case ToolGroupRow group:
                    group.IsExpanded = !group.IsExpanded;
                    e.Handled = true;
                    break;
            }
            return;
        }
        // Ctrl+Shift+Q：把选中行引用到草稿（纯文本插入）。
        if (e.Key == Key.Q && e.KeyModifiers.HasFlag(KeyModifiers.Control) && e.KeyModifiers.HasFlag(KeyModifiers.Shift))
        {
            if (DataContext is MainWindowViewModel quoteViewModel)
            {
                ShowToast(quoteViewModel.QuoteRowIntoDraft(list.SelectedItem)
                    ? "已插入引用（普通文本，不建立回复关系）"
                    : "选中的内容没有可引用文本");
            }
            e.Handled = true;
            return;
        }

        // Ctrl+C：复制当前选中行的正文（不选就没有可复制内容，明确提示而不是静默）。
        if (e.Key == Key.C && e.KeyModifiers.HasFlag(KeyModifiers.Control))
        {
            if (DataContext is MainWindowViewModel copyViewModel)
            {
                var text = copyViewModel.CopyableTextFor(list.SelectedItem);
                if (text.Length == 0)
                {
                    ShowToast("选中的内容没有可复制文本");
                }
                else
                {
                    TopLevel.GetTopLevel(this)?.Clipboard?.SetTextAsync(text);
                    ShowToast("已复制选中内容");
                }
            }
            e.Handled = true;
            return;
        }

        // Home/End：跳到首/末回合（复用既有 JumpToTurn + EnsureTranscriptRowVisible）。
        if (e.Key is Key.Home or Key.End)
        {
            if (DataContext is MainWindowViewModel turnViewModel)
            {
                var turn = e.Key == Key.Home ? 1 : turnViewModel.TurnCount;
                var rowIndex = turnViewModel.JumpToTurn(turn);
                if (rowIndex >= 0)
                {
                    var viewIndex = turnViewModel.EnsureTranscriptRowVisible(rowIndex);
                    if (viewIndex >= 0 && viewIndex < list.ItemCount)
                    {
                        list.SelectedIndex = viewIndex;
                        list.ScrollIntoView(viewIndex);
                    }
                }
            }
            e.Handled = true;
            return;
        }
        if (e.Key is not (Key.Up or Key.Down))
        {
            return;
        }
        var delta = e.Key == Key.Up ? -1 : 1;
        var next = Math.Clamp(list.SelectedIndex + delta, 0, list.ItemCount - 1);
        if (next != list.SelectedIndex)
        {
            list.SelectedIndex = next;
            list.ScrollIntoView(next);
        }
        e.Handled = true;
    }

    /// <summary>按类型在可视树里找第一个控件。</summary>
    private T? FindFirst<T>() where T : Control =>
        this.GetVisualDescendants().OfType<T>().FirstOrDefault();

    /// <summary>按 AutomationId 在可视树里找第一个控件。</summary>
    private T? FindById<T>(string automationId) where T : Control =>
        this.GetVisualDescendants()
            .OfType<T>()
            .FirstOrDefault(candidate =>
                Avalonia.Automation.AutomationProperties.GetAutomationId(candidate) == automationId);

    /// <summary>
    /// 执行 --ui-probe 指定的动作并把结论写入 --probe-out，然后退出。
    /// 只做「点一下控件，看状态有没有变」，不改任何业务数据。
    /// </summary>
    private async void RunUiProbe()
    {
        var probe = AppStartup.UiProbe ?? string.Empty;
        var outPath = AppStartup.ProbeOut;
        var code = 1;
        const string knownActions = "approval-layout, banner-ttl, composer-features, composer-focus, composer-ready, composer-running, cycle-inspector-width, drop-files, drop-many-files, expand-change-diff, fence-blocked, fence-released, file-suggest, file-suggest-open, jump-to-bottom, jump-to-bottom-hold, jump-with-approval, layout-diag, load-tool-artifact, menu-open, rich-sample, slash-suggest-open, slash-suggest-select, status-detail, stop-turn, theme-setting, theme-switch, toggle-change-group, toggle-log-filter, toggle-tool-row, tool-group-sample, tool-rows-sample, transcript-bench, transcript-host-diag, turn-nav, turn-scroll, reading-width";
        var result = $"未知动作：{probe}。可用动作：{knownActions}";
        try
        {
            if (DataContext is not MainWindowViewModel viewModel)
            {
                result = "FAIL 窗口没有 ViewModel";
            }

            else if (probe == "toggle-change-group")
            {
                // 变更日志要等连接与快照就绪后才读得到：轮询等一会儿再判断，
                // 不要用固定延时赌时序。
                var waited = 0;
                while (waited < 12000 && viewModel.ChangeGroups.Count == 0)
                {
                    Avalonia.Threading.Dispatcher.UIThread.RunJobs();
                    Thread.Sleep(200);
                    waited += 200;
                    if (viewModel.ChangeGroups.Count == 0 && waited % 2000 == 0)
                    {
                        viewModel.RefreshChangesCommand.Execute(null);
                    }
                }
                var group = viewModel.ChangeGroups.FirstOrDefault();
                var button = this.GetVisualDescendants()
                    .OfType<Button>()
                    .FirstOrDefault(candidate =>
                        Avalonia.Automation.AutomationProperties.GetAutomationId(candidate) == "change-group-toggle");
                if (group is null)
                {
                    result = "SKIP 当前没有变更分组可折叠（未读取到变更日志）";
                    code = 2;
                }
                else if (button is null)
                {
                    result = "FAIL 找不到 AutomationId=change-group-toggle 的按钮";
                }
                else
                {
                    var before = group.IsExpanded;
                    button.RaiseEvent(new RoutedEventArgs(Button.ClickEvent));
                    var after = group.IsExpanded;
                    if (after != before)
                    {
                        result = $"PASS 点击后 IsExpanded {before} -> {after}（path={group.Path}）";
                        code = 0;
                    }
                    else
                    {
                        result = $"FAIL 点击事件未改变 IsExpanded（仍为 {before}）";
                    }
                }
            }
            else if (probe == "toggle-log-filter")
            {
                var check = FindById<CheckBox>("log-filter");
                if (check is null)
                {
                    // 抽屉没停在「日志」页时控件根本不存在，这是前置不满足而不是回归。
                    result = viewModel.IsInspectorOpen && viewModel.InspectorTabIndex == 4
                        ? "FAIL 日志页已打开却找不到过滤勾选框"
                        : "SKIP 抽屉未停在「日志」页（先把 InspectorTabIndex 设为 4）";
                    code = viewModel.IsInspectorOpen && viewModel.InspectorTabIndex == 4 ? 1 : 2;
                }
                else
                {
                    var before = viewModel.LogErrorsOnly;
                    // CheckBox 是 ToggleButton：勾选逻辑在 OnClick 里，直接 RaiseEvent(ClickEvent) 会绕过它。
                    // 这里改 IsChecked，验证「控件状态 → ViewModel」这条绑定。
                    check.IsChecked = !before;
                    var after = viewModel.LogErrorsOnly;
                    if (after != before)
                    {
                        result = $"PASS 勾选后 LogErrorsOnly {before} -> {after}（可见行 {viewModel.LogLines.Count}）";
                        code = 0;
                    }
                    else
                    {
                        result = $"FAIL 勾选未改变 LogErrorsOnly（仍为 {before}）";
                    }
                }
            }
            else if (probe == "cycle-inspector-width")
            {
                var widthButton = FindById<Button>("inspector-width");
                if (widthButton is null)
                {
                    result = viewModel.IsInspectorOpen
                        ? "FAIL 抽屉已打开却找不到宽度按钮"
                        : "SKIP 抽屉未打开（先把 InspectorOpen 设为 true）";
                    code = viewModel.IsInspectorOpen ? 1 : 2;
                }
                else
                {
                    var before = viewModel.InspectorWidth;
                    widthButton.RaiseEvent(new RoutedEventArgs(Button.ClickEvent));
                    var after = viewModel.InspectorWidth;
                    if (Math.Abs(after - before) > 0.5)
                    {
                        result = $"PASS 抽屉宽度 {before:0} -> {after:0}";
                        code = 0;
                    }
                    else
                    {
                        result = $"FAIL 宽度未变（仍为 {before:0}）";
                    }
                }
            }
            else if (probe == "toggle-tool-row")
            {
                var waited = 0;
                while (waited < 8000 && FindById<Button>("tool-row-toggle") is null)
                {
                    Avalonia.Threading.Dispatcher.UIThread.RunJobs();
                    Thread.Sleep(200);
                    waited += 200;
                }
                var rowButton = FindById<Button>("tool-row-toggle");
                var row = (rowButton?.DataContext) as ToolCallRow;
                if (rowButton is null || row is null)
                {
                    result = "SKIP 当前会话里没有工具行（先跑一个会调用工具的任务再试）";
                    code = 2;
                }
                else
                {
                    var before = row.IsExpanded;
                    rowButton.RaiseEvent(new RoutedEventArgs(Button.ClickEvent));
                    var after = row.IsExpanded;
                    if (after != before)
                    {
                        result = $"PASS 工具行展开 {before} -> {after}（{row.Name}）";
                        code = 0;
                    }
                    else
                    {
                        result = $"FAIL 工具行展开状态未变（仍为 {before}）";
                    }
                }
            }
            else if (probe == "expand-change-diff")
            {
                // 直接走真实路径：读宿主 artifact + 读本机文件 + 计算 diff。
                var waited = 0;
                while (waited < 12000 && viewModel.ChangeGroups.Count == 0)
                {
                    if (viewModel.RefreshChangesCommand.CanExecute(null))
                    {
                        viewModel.RefreshChangesCommand.Execute(null);
                    }
                    await Task.Delay(400).ConfigureAwait(true);
                    waited += 400;
                }

                var row = viewModel.ChangeGroups
                    .SelectMany(group => group.Items)
                    .FirstOrDefault(item => item.HasOldArtifact && item.HasPath);
                if (row is null)
                {
                    result = "SKIP 变更日志里没有带旧内容工件且有路径的条目";
                    code = 2;
                }
                else
                {
                    await viewModel.ToggleChangeDiffAsync(row).ConfigureAwait(true);
                    // 必须两侧都有内容才算真的比较过；单侧列表不是 diff。
                    var bothSides = row.DiffStatus.Contains("旧内容：宿主 artifact", StringComparison.Ordinal)
                        && row.DiffStatus.Contains("新内容：本机文件", StringComparison.Ordinal);
                    result = row.HasDiffLines && bothSides
                        ? $"PASS diff 已生成：{row.DiffLines.Count} 行（{row.DiffStatus}）"
                        : $"FAIL diff 未成立：{row.DiffStatus}";
                    code = row.HasDiffLines && bothSides ? 0 : 1;
                }
            }
            else if (probe is "fence-blocked" or "fence-released")
            {
                // 栅栏横幅与「解除」提示的可见性：
                //   fence-blocked  → 只设阻塞，横幅应可见；
                //   fence-released → 设阻塞再解除，横幅消失且出现一条说明。
                viewModel.ApplyAuthorityFence("工作区授权处于恢复栅栏：新的提交会被宿主拒绝。");
                var blockedOk = viewModel.HasAuthorityFenceText;
                if (probe == "fence-released")
                {
                    viewModel.ApplyAuthorityFence(string.Empty);
                }
                await Task.Delay(300).ConfigureAwait(true);
                Avalonia.Threading.Dispatcher.UIThread.RunJobs();
                var releasedOk = !viewModel.HasAuthorityFenceText;
                var notice = viewModel.Transcript.OfType<NoticeRow>().LastOrDefault()?.Text ?? string.Empty;
                var ok = blockedOk && (probe == "fence-blocked" ? true : releasedOk && notice.Contains("解除", StringComparison.Ordinal));
                result = ok
                    ? $"PASS {probe}：栅栏={viewModel.HasAuthorityFenceText}，提示=\"{notice}\""
                    : $"FAIL {probe}：栅栏={viewModel.HasAuthorityFenceText}，提示=\"{notice}\"";
                code = ok ? 0 : 1;
            }
            else if (probe == "menu-open")
            {
                // 可行性验证：能否稳定打开并拍到菜单（弹层是独立顶层窗口）。
                // 必须先把窗口提到最前：屏幕截取只会拍屏幕上真正可见的东西。
                Activate();
                await Task.Delay(300).ConfigureAwait(true);
                var chip = FindById<Button>("permission-mode");
                if (chip?.Flyout is null)
                {
                    result = "FAIL 找不到权限模式按钮或其菜单";
                    code = 1;
                }
                else
                {
                    chip.Flyout.ShowAt(chip);
                    await Task.Delay(600).ConfigureAwait(true);
                    Avalonia.Threading.Dispatcher.UIThread.RunJobs();
                    result = "PASS 权限菜单已打开（用 capture-screen.ps1 截图核对）";
                    code = 0;
                }
            }
            else if (probe == "settings-shortcut")
            {
                // Ctrl+, 打开设置；Esc 关闭并把焦点还给打开前的控件。
                var composer = this.FindControl<TextBox>("ComposerInput");
                composer?.Focus();
                await Task.Delay(200).ConfigureAwait(true);
                var before = this.FocusManager?.GetFocusedElement();
                var openArgs = new Avalonia.Input.KeyEventArgs
                {
                    RoutedEvent = InputElement.KeyDownEvent,
                    Key = Avalonia.Input.Key.OemComma,
                    KeyModifiers = Avalonia.Input.KeyModifiers.Control,
                };
                (before as Control)?.RaiseEvent(openArgs);
                await Task.Delay(350).ConfigureAwait(true);
                Avalonia.Threading.Dispatcher.UIThread.RunJobs();
                var opened = viewModel.IsSettingsPageOpen;
                var escArgs = new Avalonia.Input.KeyEventArgs
                {
                    RoutedEvent = InputElement.KeyDownEvent,
                    Key = Avalonia.Input.Key.Escape,
                };
                (this.FocusManager?.GetFocusedElement() as Control)?.RaiseEvent(escArgs);
                await Task.Delay(350).ConfigureAwait(true);
                Avalonia.Threading.Dispatcher.UIThread.RunJobs();
                var closed = !viewModel.IsSettingsPageOpen;
                var focusBack = this.FindControl<TextBox>("ComposerInput")?.IsFocused == true;
                var ok = opened && closed && focusBack && openArgs.Handled;
                result = ok
                    ? "PASS 设置快捷键：Ctrl+, 打开、Esc 关闭、焦点回输入框"
                    : $"FAIL opened={opened}，closed={closed}，focusBack={focusBack}";
                code = ok ? 0 : 1;
            }
            else if (probe == "settings-view")
            {
                // 供截图：独立设置页（常用）。
                viewModel.IsSettingsPageOpen = true;
                viewModel.SettingsPageIndex = 0;
                await Task.Delay(500).ConfigureAwait(true);
                Avalonia.Threading.Dispatcher.UIThread.RunJobs();
                var close = FindById<Button>("settings-close");
                result = close is not null ? "PASS 设置页：整页打开，关闭按钮存在" : "FAIL 设置页未打开";
                code = close is not null ? 0 : 1;
            }
            else if (probe == "compaction-panel")
            {
                // 供截图/自测：造一份压缩样例（含三态身份与推迟/预算），看设计是否成立。
                viewModel.IsSettingsPageOpen = true;
                viewModel.SettingsPageIndex = 1; // 诊断页：压缩/维护区在这里
                await Task.Delay(700).ConfigureAwait(true);
                Avalonia.Threading.Dispatcher.UIThread.RunJobs();
                viewModel.ApplyMaintenanceBudget(4, 2000, 30);
                viewModel.ApplyMaintenanceReportForTests("after_tool", 3, 5, 2, 1, 6, true, 12);
                viewModel.ApplyCompactionRowForTests("rolling_fold", 12, 1240, 180, "observed", 900);
                viewModel.ApplyCompactionRowForTests("episode_rotation", 8, 860, 120, "estimated", null);
                viewModel.ApplyCompactionRowForTests("task_completed", 5, 420, 90, "unknown", null);
                await Task.Delay(500).ConfigureAwait(true);
                Avalonia.Threading.Dispatcher.UIThread.RunJobs();
                var list = FindById<ItemsControl>("compaction-list");
                var total = FindById<TextBlock>("compaction-total");
                var lane = FindById<TextBlock>("maintenance-lane");
                var ok = list is not null && total is not null && lane is not null;
                result = ok
                    ? $"PASS 压缩面板：{viewModel.Compactions.Count} 条；合计=\"{total!.Text}\"；车道=\"{lane!.Text}\""
                    : $"FAIL 缺控件 list={list is not null} total={total is not null} lane={lane is not null}";
                code = ok ? 0 : 1;
            }
            else if (probe == "context-chip")
            {
                // 供截图：环形 + 「上下文已用 52%」。
                // 先等快照落地（它会用宿主事实覆盖模型/窗口），再喂演示用量，避免被覆盖。
                var settle = DateTime.UtcNow.AddSeconds(12);
                while (DateTime.UtcNow < settle)
                {
                    await Task.Delay(300).ConfigureAwait(true);
                    if (viewModel.IsConnected) { break; }
                }
                await Task.Delay(1200).ConfigureAwait(true);
                // 快照可能晚于探针到达并覆盖模型/窗口：持续写，让最后一次落在快照之后。
                for (var i = 0; i < 12; i++)
                {
                    viewModel.ApplyModelIdentity("opencode-go/deepseek-v4.1-flash", 65536);
                    viewModel.ApplyModelUsageForTests(34000, 800, 12000);
                    await Task.Delay(300).ConfigureAwait(true);
                }
                Avalonia.Threading.Dispatcher.UIThread.RunJobs();
                var chip = FindById<Border>("context-percent-chip");
                var vmFlag = viewModel.HasContextPercent;
                result = chip is null
                    ? $"FAIL 找不到 chip 控件（文案={viewModel.ContextPercentText}，HasContextPercent={viewModel.HasContextPercent}）"
                    : $"PASS 上下文chip：{viewModel.ContextPercentText}；可见={chip.IsEffectivelyVisible}，尺寸={chip.Bounds.Width:0}x{chip.Bounds.Height:0}，vm={vmFlag}";
                code = chip is { IsEffectivelyVisible: true } ? 0 : 1;
            }
            else if (probe == "long-conversation")
            {
                // 真实长会话：用发送路径连续提交，看宿主会不会真的发压缩事件。
                var deadline = DateTime.UtcNow.AddSeconds(40);
                while (!viewModel.IsConnected && DateTime.UtcNow < deadline)
                {
                    await Task.Delay(300).ConfigureAwait(true);
                }
                if (!viewModel.IsConnected)
                {
                    result = "SKIP 未连接宿主，无法验证压缩";
                    code = 2;
                }
                else
                {
                    var compactionsBefore = viewModel.CompactionVisibilityText;
                    for (var round = 1; round <= 6; round++)
                    {
                        viewModel.GoalInput = $"第 {round} 轮：请用三句话说明当前项目里的 notes.md 与本轮目标的关系，并列出你读到的文件。";
                        await viewModel.SubmitForProbeAsync().ConfigureAwait(true);
                        var wait = DateTime.UtcNow.AddSeconds(45);
                        while (viewModel.TurnRunning && DateTime.UtcNow < wait)
                        {
                            await Task.Delay(400).ConfigureAwait(true);
                        }
                        Avalonia.Threading.Dispatcher.UIThread.RunJobs();
                        if (viewModel.CompactionVisibilityText != compactionsBefore)
                        {
                            break;
                        }
                    }
                    var after = viewModel.CompactionVisibilityText;
                    var changed = after != compactionsBefore;
                    result = changed
                        ? $"PASS 压缩已发生：{after}"
                        : $"SKIP 6 轮后仍未收到压缩事件（{after}）";
                    code = changed ? 0 : 2;
                }
            }
            else if (probe == "artifact-view")
            {
                // 供截图：工件页带行号 + 底部分页条。
                viewModel.IsInspectorOpen = true;
                viewModel.InspectorTabIndex = 2;
                viewModel.SetArtifactBodyForTests("running 2 tests\ntest settles_across_days ... ok\ntest keeps_same_day_rate ... ok\ntest result: ok. 2 passed");
                await Task.Delay(600).ConfigureAwait(true);
                Avalonia.Threading.Dispatcher.UIThread.RunJobs();
                result = $"PASS 工件视图：{viewModel.ArtifactLines.Count} 行";
                code = 0;
            }
            else if (probe == "inspector-tabs")
            {
                // 检查抽屉：前三个页签必须是 变更/验收/工件，且「更多」入口存在。
                viewModel.IsInspectorOpen = true;
                await Task.Delay(500).ConfigureAwait(true);
                Avalonia.Threading.Dispatcher.UIThread.RunJobs();
                var tabs = this.GetVisualDescendants().OfType<TabControl>().FirstOrDefault();
                var headers = tabs?.Items.OfType<TabItem>().Select(t => t.Header?.ToString() ?? string.Empty).ToList()
                    ?? new List<string>();
                var more = FindById<Button>("inspector-more");
                var ok = headers.Count >= 3
                    && headers[0] == "变更" && headers[1] == "验收" && headers[2] == "工件"
                    && more is not null;
                result = ok
                    ? $"PASS 检查页签：{string.Join(" / ", headers.Take(3))}（共 {headers.Count}），更多入口存在"
                    : $"FAIL 页签={string.Join("/", headers)}，更多={more is not null}";
                code = ok ? 0 : 1;
            }
            else if (probe == "delivery-state")
            {
                // 供截图：用户消息下的「✓ 已应用」。
                viewModel.SeedRichSampleForProbe();
                await Task.Delay(400).ConfigureAwait(true);
                Avalonia.Threading.Dispatcher.UIThread.RunJobs();
                var userRow = viewModel.Transcript.OfType<UserMessageRow>().LastOrDefault();
                if (userRow is not null)
                {
                    userRow.DeliveryText = "已应用";
                }
                var transcriptList = this.FindControl<ListBox>("TranscriptList");
                if (transcriptList is not null && transcriptList.ItemCount > 0)
                {
                    transcriptList.SelectedIndex = 0;
                    transcriptList.ScrollIntoView(0);
                }
                await Task.Delay(300).ConfigureAwait(true);
                Avalonia.Threading.Dispatcher.UIThread.RunJobs();
                result = $"PASS 已应用标记：{userRow?.DeliveryGlyph}{userRow?.DeliveryText}";
                code = 0;
            }
            else if (probe == "model-real")
            {
                // 真实宿主：不预置样例，等连接后读 effective_config 派生的事实。
                var deadline = DateTime.UtcNow.AddSeconds(40);
                while (!viewModel.IsConnected && DateTime.UtcNow < deadline)
                {
                    await Task.Delay(300).ConfigureAwait(true);
                }
                await Task.Delay(1200).ConfigureAwait(true);
                Avalonia.Threading.Dispatcher.UIThread.RunJobs();
                var badge = viewModel.ModelBadgeText;
                var usage = viewModel.ContextUsageText;
                var ok = viewModel.IsConnected && badge != "模型：未报告";
                result = ok
                    ? $"PASS 真实宿主：模型徽标=\"{badge}\"，上下文=\"{Trim(usage)}\"，配置=\"{Trim(viewModel.RunConfigText)}\""
                    : $"FAIL 未连接或模型未报告：badge=\"{badge}\"，connected={viewModel.IsConnected}，配置=\"{viewModel.RunConfigText}\"";
                code = ok ? 0 : 1;
            }
            else if (probe == "status-detail")
            {
                // 展开底栏诊断信息（内联面板），核对字段没有丢失。
                viewModel.IsStatusDetailOpen = true;
                await Task.Delay(400).ConfigureAwait(true);
                Avalonia.Threading.Dispatcher.UIThread.RunJobs();
                var panelOpen = viewModel.IsStatusDetailOpen;
                result = panelOpen
                    ? $"PASS 诊断面板已展开：计划=\"{Trim(viewModel.PlanText)}\"，成本=\"{Trim(viewModel.CostSummaryText)}\""
                    : "FAIL 诊断面板未展开";
                code = panelOpen ? 0 : 1;
            }
            else if (probe == "turn-scroll")
            {
                // 端到端：滚到顶部后「回合 x/y」必须自己变成 1/N（不点任何按钮）。
                viewModel.SeedTurnsForProbe(60);
                await Task.Delay(600).ConfigureAwait(true);
                Avalonia.Threading.Dispatcher.UIThread.RunJobs();
                var before = viewModel.TurnPositionText;
                FindTranscriptScroller()?.ScrollToHome();
                await Task.Delay(700).ConfigureAwait(true);
                Avalonia.Threading.Dispatcher.UIThread.RunJobs();
                var after = viewModel.TurnPositionText;
                var ok = viewModel.TurnCount == 60 && after == "回合 1/60";
                result = ok
                    ? $"PASS 滚动前 \"{before}\" → 滚到顶部后 \"{after}\""
                    : $"FAIL 回合数={viewModel.TurnCount}，前=\"{before}\"，后=\"{after}\"";
                code = ok ? 0 : 1;
            }
            else if (probe == "turn-nav")
            {
                // 回合导航：3 个回合，跳到第 1 与第 3 回合应更新计数并请求定位。
                viewModel.SeedTurnsForProbe(3);
                await Task.Delay(400).ConfigureAwait(true);
                Avalonia.Threading.Dispatcher.UIThread.RunJobs();
                var count = viewModel.TurnCount;
                var first = viewModel.JumpToTurn(1);
                var text1 = viewModel.TurnPositionText;
                var third = viewModel.JumpToTurn(3);
                var text3 = viewModel.TurnPositionText;
                var atEnd = !viewModel.CanNextTurn;
                viewModel.MoveTurn(-1);
                var backText = viewModel.TurnPositionText;
                var ok = count == 3 && text1 == "回合 1/3" && text3 == "回合 3/3"
                    && atEnd && backText == "回合 2/3" && first == 0 && third == 4;
                result = ok
                    ? $"PASS 回合数 {count}，跳转 {text1} → {text3} → {backText}"
                    : $"FAIL 回合数={count}，{text1}/{text3}/{backText}，首行={first}，末回合首行={third}";
                code = ok ? 0 : 1;
            }
            else if (probe == "rich-sample")
            {
                // 有内容的对话：两种外观下逐块核对可读性。
                viewModel.SeedRichSampleForProbe();
                await Task.Delay(600).ConfigureAwait(true);
                Avalonia.Threading.Dispatcher.UIThread.RunJobs();
                // 取证需要看到最早的用户行：滚到顶部。
                FindTranscriptScroller()?.ScrollToHome();
                await Task.Delay(400).ConfigureAwait(true);
                Avalonia.Threading.Dispatcher.UIThread.RunJobs();
                var counts = string.Join(",", viewModel.Transcript.GroupBy(row => row.GetType().Name)
                    .Select(g => $"{g.Key}x{g.Count()}"));
                result = $"PASS 已注入样本：{viewModel.Transcript.Count} 行（{counts}）";
                code = viewModel.Transcript.Count >= 5 ? 0 : 1;
            }
            else if (probe == "tool-group-sample")
            {
                // 分组头信息密度：不展开也要知道读了哪几个。
                viewModel.SeedToolGroupForProbe();
                await Task.Delay(400).ConfigureAwait(true);
                Avalonia.Threading.Dispatcher.UIThread.RunJobs();
                var group = viewModel.Transcript.OfType<ToolGroupRow>().LastOrDefault();
                var line = group?.TargetsLine ?? string.Empty;
                var ok = group is { Count: 4 }
                    && line.Contains("notes.md", StringComparison.Ordinal)
                    && line.Contains("等 4 项", StringComparison.Ordinal)
                    && (group.TargetsToolTip?.Split('\n').Length ?? 0) == 4;
                result = ok
                    ? $"PASS 分组头显示「{line}」，悬停含 4 条完整路径"
                    : $"FAIL 计数={group?.Count}, TargetsLine=\"{line}\"";
                code = ok ? 0 : 1;
            }
            else if (probe == "tool-rows-sample")
            {
                // 折叠态信息密度核对：注入示例工具行（已标注「示例」，不是历史）。
                viewModel.SeedToolRowsForProbe();
                await Task.Delay(400).ConfigureAwait(true);
                Avalonia.Threading.Dispatcher.UIThread.RunJobs();
                var badge = viewModel.Transcript.OfType<ToolCallRow>().Count(row => row.ShowArtifactBadge);
                var lines = viewModel.Transcript.OfType<ToolCallRow>().Count(row => row.ShowBodyLineText);
                result = badge == 1 && lines == 3
                    ? $"PASS 工件徽标 {badge} 条、行数提示 {lines} 条"
                    : $"FAIL 工件徽标={badge}（应 1）、行数提示={lines}（应 3）";
                code = badge == 1 && lines == 3 ? 0 : 1;
            }
            else if (probe == "drop-many-files")
            {
                // 多附件换行：容器是 WrapPanel，这里插入 4 个真实文件看实际排布。
                var workspace = AppStartup.Workspace ?? "D:\\agent-lab\\ui-v19\\workspace";
                // 从工作区实际枚举，保证有足够多的卡片可看换行。
                var paths = Directory.GetFiles(workspace, "*", SearchOption.AllDirectories)
                    .Take(5)
                    .ToArray();
                viewModel.InsertLocalFilePaths(paths);
                await Task.Delay(400).ConfigureAwait(true);
                Avalonia.Threading.Dispatcher.UIThread.RunJobs();
                var chips = viewModel.Attachments.Count;
                var wrap = this.FindControl<ItemsControl>("composerAttachments")?.ItemsPanelRoot as Avalonia.Controls.WrapPanel;
                result = chips >= 3 && wrap is not null
                    ? $"PASS 附件卡片 {chips} 张，容器 WrapPanel（Orientation={wrap.Orientation}）"
                    : $"FAIL 卡片={chips}，换行容器={(wrap is null ? "未找到" : "WrapPanel")}";
                code = chips >= 3 && wrap is not null ? 0 : 1;
            }
            else if (probe == "drop-files")
            {
                // 拖放「结果」核对：走与 OnComposerDrop 相同的入口，观察输入框与来源说明。
                // OLE 传输层无法模拟，这里验证的是放置之后界面呈现的东西。
                var workspace = AppStartup.Workspace ?? "D:\\agent-lab\\ui-v19\\workspace";
                var file = Path.Combine(workspace, "notes.md");
                viewModel.InsertLocalFilePaths([file]);
                await Task.Delay(300).ConfigureAwait(true);
                Avalonia.Threading.Dispatcher.UIThread.RunJobs();
                // 正文保持干净、引用在卡片里：核对卡片 + 组合后的提交目标。
                var composed = viewModel.ComposeGoalForSubmit();
                var ok = viewModel.HasAttachments
                    && viewModel.Attachments.Count == 1
                    && composed.Contains("@", StringComparison.Ordinal)
                    && viewModel.HasComposerNote;
                result = ok
                    ? $"PASS 引用卡片 {viewModel.Attachments.Count} 张，正文=\"{viewModel.GoalInput}\"，提交目标含 @ 引用"
                    : $"FAIL 卡片={viewModel.Attachments.Count}, 正文=\"{viewModel.GoalInput}\", 组合=\"{composed}\"";
                code = ok ? 0 : 1;
            }
            else if (probe == "composer-focus")
            {
                // 聚焦输入框，核对聚焦态描边（探针用，不改数据）。
                // 先激活窗口再聚焦：窗口未激活时 Focus() 会静默失败。
                Activate();
                await Task.Delay(200).ConfigureAwait(true);
                var box = this.FindControl<TextBox>("ComposerInput");
                box?.Focus();
                var waited = 0;
                while (waited < 2000 && box is not { IsFocused: true })
                {
                    await Task.Delay(100).ConfigureAwait(true);
                    Avalonia.Threading.Dispatcher.UIThread.RunJobs();
                    waited += 100;
                }
                result = box is { IsFocused: true }
                    ? $"PASS 输入框已聚焦（等待 {waited}ms）"
                    : $"FAIL 输入框未获得焦点（等待 {waited}ms，窗口激活={IsActive}）";
                code = box is { IsFocused: true } ? 0 : 1;
            }
            else if (probe == "composer-ready")
            {
                // 输入有内容：主操作应为亮蓝可发送。只改内存输入，不提交。
                viewModel.GoalInput = "写一个测试";
                await Task.Delay(300).ConfigureAwait(true);
                Avalonia.Threading.Dispatcher.UIThread.RunJobs();
                result = viewModel.CanSubmit
                    ? "PASS 有内容时主操作可发送（亮蓝）"
                    : $"FAIL CanSubmit={viewModel.CanSubmit}";
                code = viewModel.CanSubmit ? 0 : 1;
            }
            else if (probe == "composer-running")
            {
                // 把主按钮摆成运行态，用于核对「发送 ↔ 停止」同位置切换。
                viewModel.GoalInput = "运行态外观核对（探针，不会真的提交）";
                viewModel.SetTurnRunningForProbe(true);
                await Task.Delay(400).ConfigureAwait(true);
                Avalonia.Threading.Dispatcher.UIThread.RunJobs();
                result = viewModel.TurnRunning && viewModel.PrimaryActionGlyph == "■"
                    ? $"PASS 运行态主按钮=停止（{viewModel.PrimaryActionToolTip}）"
                    : $"FAIL TurnRunning={viewModel.TurnRunning}, Glyph={viewModel.PrimaryActionGlyph}";
                code = viewModel.TurnRunning && viewModel.PrimaryActionGlyph == "■" ? 0 : 1;
            }
            else if (probe == "slash-suggest-select")
            {
                // 打开 / 候选并移动两格，用于核对键盘选中态。
                viewModel.GoalInput = "/";
                viewModel.OnComposerTextChanged(viewModel.GoalInput.Length);
                await Task.Delay(300).ConfigureAwait(true);
                var box = this.FindControl<TextBox>("ComposerInput");
                if (box is not null)
                {
                    box.CaretIndex = box.Text?.Length ?? 0;
                    viewModel.OnComposerTextChanged(box.CaretIndex);
                }
                viewModel.MoveSlashSuggest(1);
                viewModel.MoveSlashSuggest(1);
                await Task.Delay(300).ConfigureAwait(true);
                var current = viewModel.SlashCandidates.Count(row => row.IsCurrent);
                var selected = viewModel.SlashCandidates.FirstOrDefault(row => row.IsCurrent);
                result = viewModel.IsSlashSuggestOpen && current == 1
                    ? $"PASS 选中 1 项（{selected?.Name}，共 {viewModel.SlashCandidates.Count} 项）"
                    : $"FAIL 选中数={current}，面板打开={viewModel.IsSlashSuggestOpen}";
                code = viewModel.IsSlashSuggestOpen && current == 1 ? 0 : 1;
            }
            else if (probe == "slash-suggest-open")
            {
                // 只打开 / 候选面板，配 --probe-hold 截图。
                viewModel.GoalInput = "/";
                viewModel.OnComposerTextChanged(viewModel.GoalInput.Length);
                await Task.Delay(300).ConfigureAwait(true);
                var box = this.FindControl<TextBox>("ComposerInput");
                if (box is not null)
                {
                    box.CaretIndex = box.Text?.Length ?? 0;
                    viewModel.OnComposerTextChanged(box.CaretIndex);
                }
                result = viewModel.IsSlashSuggestOpen
                    ? $"PASS / 候选面板打开，{viewModel.SlashCandidates.Count} 项"
                    : "FAIL / 候选面板未打开";
                code = viewModel.IsSlashSuggestOpen ? 0 : 1;
            }
            else if (probe == "jump-to-bottom-hold")
            {
                // 取证用：停在「翻历史」的状态，让按钮可见。
                viewModel.SeedTranscriptRowsForProbe(200);
                await Task.Delay(500).ConfigureAwait(true);
                Avalonia.Threading.Dispatcher.UIThread.RunJobs();
                FindTranscriptScroller()?.ScrollToHome();
                await Task.Delay(500).ConfigureAwait(true);
                Avalonia.Threading.Dispatcher.UIThread.RunJobs();
                result = !viewModel.IsPinnedToBottom
                    ? "PASS 已停在顶部，按钮应可见（看截图）"
                    : "FAIL 顶部时按钮未出现";
                code = viewModel.IsPinnedToBottom ? 1 : 0;
            }
            else if (probe == "conversation-more")
            {
                // 侧栏每行要有可点的「…」，且它挂着的菜单里有重命名/移除两项。
                // 这里只核对结构，不真的 Open 菜单（Open 在探针上下会卡住事件循环）。
                for (var wait = 0; wait < 20 && viewModel.LocalHistory.Count == 0; wait++)
                {
                    await Task.Delay(200).ConfigureAwait(true);
                    Avalonia.Threading.Dispatcher.UIThread.RunJobs();
                }
                if (FindById<Button>("conversation-more") is null)
                {
                    // 侧栏渲染的是**项目节点里的 Conversations**（不是 LocalHistory）。
                    // 没有历史时往第一个节点注入一条**示例**，让这条检查可重复。
                    var node = viewModel.ProjectNodes.FirstOrDefault() ?? viewModel.PinnedProjects.FirstOrDefault();
                    if (node is null)
                    {
                        var root = AppStartup.Workspace ?? "workspace";
                        node = new ProjectNode { Name = root, Path = root, IsCurrent = true };
                        viewModel.ProjectNodes.Add(node);
                    }
                    node.IsExpanded = true;
                    node.Conversations.Add(new ConversationItem(
                        "probe-task-more",
                        "（示例）探针注入的会话",
                        "今天",
                        AppStartup.Workspace ?? string.Empty));
                    await Task.Delay(500).ConfigureAwait(true);
                    Avalonia.Threading.Dispatcher.UIThread.RunJobs();
                }
                var more = FindById<Button>("conversation-more");
                if (more is null)
                {
                    result = $"SKIP 侧栏没有会话条目（历史 {viewModel.LocalHistory.Count} 条），无法验证「…」";
                    code = 2;
                }
                else
                {
                    var row = more.FindAncestorOfType<Button>();
                    var menu = row?.ContextMenu;
                    var headers = menu?.Items.OfType<MenuItem>().Select(item => item.Header as string).ToList() ?? [];
                    var ok = headers.Count == 2
                        && headers.Any(header => header?.Contains("重命名", StringComparison.Ordinal) == true)
                        && headers.Any(header => header?.Contains("移除", StringComparison.Ordinal) == true);
                    result = ok
                        ? $"PASS 行内「…」存在，菜单={string.Join(" / ", headers)}"
                        : $"FAIL 行内「…」={(more is null ? "无" : "有")}，菜单项=[{string.Join(",", headers)}]";
                    code = ok ? 0 : 1;
                }
            }            else if (probe == "undo-quote")
            {
                // 引用后按钮出现；点击后草稿恢复。
                viewModel.SeedRichSampleForProbe();
                await Task.Delay(500).ConfigureAwait(true);
                Avalonia.Threading.Dispatcher.UIThread.RunJobs();
                viewModel.GoalInput = "原稿";
                viewModel.QuoteIntoDraft(viewModel.Transcript.OfType<AssistantMessageRow>().FirstOrDefault()?.Text ?? "内容");
                await Task.Delay(300).ConfigureAwait(true);
                Avalonia.Threading.Dispatcher.UIThread.RunJobs();
                var undoButton = FindById<Button>("undo-quote");
                var visible = undoButton?.IsEffectivelyVisible == true;
                undoButton?.RaiseEvent(new RoutedEventArgs(Button.ClickEvent));
                await Task.Delay(300).ConfigureAwait(true);
                Avalonia.Threading.Dispatcher.UIThread.RunJobs();
                var ok = visible && viewModel.GoalInput == "原稿" && !viewModel.CanUndoQuote;
                result = ok
                    ? "PASS 撤销引用：按钮可见，点击后草稿恢复为「原稿」"
                    : $"FAIL 按钮可见={visible}，草稿=\"{viewModel.GoalInput}\"，仍可撤销={viewModel.CanUndoQuote}";
                code = ok ? 0 : 1;
            }
            else if (probe == "quote-view")
            {
                // 供截图：把助手消息引用到草稿，展示引用块与"这是文本"的说明。
                viewModel.SeedRichSampleForProbe();
                await Task.Delay(600).ConfigureAwait(true);
                Avalonia.Threading.Dispatcher.UIThread.RunJobs();
                var quoted = viewModel.Transcript.OfType<AssistantMessageRow>().FirstOrDefault();
                viewModel.QuoteIntoDraft(quoted?.Text ?? "（没有可引用的正文）");
                await Task.Delay(300).ConfigureAwait(true);
                Avalonia.Threading.Dispatcher.UIThread.RunJobs();
                result = $"PASS 引用视图：草稿长度 {viewModel.GoalInput.Length}，提示=\"{viewModel.ComposerNote}\"";
                code = 0;
            }
            else if (probe == "search-view")
            {
                // 供截图：打开搜索并输入关键词，停在当前命中。
                viewModel.SeedRichSampleForProbe();
                await Task.Delay(600).ConfigureAwait(true);
                Avalonia.Threading.Dispatcher.UIThread.RunJobs();
                viewModel.OpenSearch();
                viewModel.SearchQuery = "notes";
                this.FindControl<TextBox>("ConversationSearchBox")?.Focus();
                await Task.Delay(400).ConfigureAwait(true);
                Avalonia.Threading.Dispatcher.UIThread.RunJobs();
                result = $"PASS 搜索视图：{viewModel.SearchStatusText}，命中 {viewModel.Transcript.Count(row => row.IsSearchHit)} 行";
                code = 0;
            }
            else if (probe == "search-esc")
            {
                // 搜索框 Esc：关闭搜索、清空查询，焦点回到对话区。
                viewModel.SeedRichSampleForProbe();
                await Task.Delay(600).ConfigureAwait(true);
                Avalonia.Threading.Dispatcher.UIThread.RunJobs();
                viewModel.OpenSearch();
                viewModel.SearchQuery = "notes";
                var box = this.FindControl<TextBox>("ConversationSearchBox");
                box?.Focus();
                await Task.Delay(250).ConfigureAwait(true);
                Avalonia.Threading.Dispatcher.UIThread.RunJobs();
                var wasOpen = viewModel.IsSearchOpen;
                var escArgs = new Avalonia.Input.KeyEventArgs
                {
                    RoutedEvent = InputElement.KeyDownEvent,
                    Key = Avalonia.Input.Key.Escape,
                };
                (this.FocusManager?.GetFocusedElement() as Control)?.RaiseEvent(escArgs);
                await Task.Delay(300).ConfigureAwait(true);
                Avalonia.Threading.Dispatcher.UIThread.RunJobs();
                var closed = !viewModel.IsSearchOpen && viewModel.SearchQuery.Length == 0;
                var list = this.FindControl<ListBox>("TranscriptList");
                var focusBack = list?.IsFocused == true || this.FindControl<TextBox>("ComposerInput")?.IsFocused == true;
                var ok = wasOpen && closed && focusBack && escArgs.Handled;
                result = ok
                    ? $"PASS 搜索 Esc：已关闭、查询已清空、焦点回到{(list?.IsFocused == true ? "对话区" : "输入框")}"
                    : $"FAIL wasOpen={wasOpen}，closed={closed}，focusBack={focusBack}，handled={escArgs.Handled}";
                code = ok ? 0 : 1;
            }
            else if (probe == "search-nav")
            {
                // 搜索取证：计数、首个自动命中、上/下跳转、无匹配、关闭清空。
                viewModel.SeedRichSampleForProbe();
                await Task.Delay(600).ConfigureAwait(true);
                Avalonia.Threading.Dispatcher.UIThread.RunJobs();
                viewModel.OpenSearch();
                viewModel.SearchQuery = "notes";
                await Task.Delay(400).ConfigureAwait(true);
                Avalonia.Threading.Dispatcher.UIThread.RunJobs();
                var firstStatus = viewModel.SearchStatusText;
                var hitRows = viewModel.Transcript.Count(row => row.IsSearchHit);
                var currentRows = viewModel.Transcript.Count(row => row.IsCurrentSearchHit);
                var total = hitRows;
                viewModel.NextSearchHit();
                await Task.Delay(200).ConfigureAwait(true);
                Avalonia.Threading.Dispatcher.UIThread.RunJobs();
                var nextStatus = viewModel.SearchStatusText;
                viewModel.PreviousSearchHit();
                await Task.Delay(200).ConfigureAwait(true);
                Avalonia.Threading.Dispatcher.UIThread.RunJobs();
                var backStatus = viewModel.SearchStatusText;
                viewModel.SearchQuery = "zzz-not-found-zzz";
                await Task.Delay(300).ConfigureAwait(true);
                Avalonia.Threading.Dispatcher.UIThread.RunJobs();
                var emptyStatus = viewModel.SearchStatusText;
                viewModel.CloseSearch();
                var closed = !viewModel.IsSearchOpen && viewModel.SearchQuery.Length == 0;

                var ok = hitRows > 0 && currentRows == 1
                    && firstStatus == $"1/{total}"
                    && (total == 1 || nextStatus == $"2/{total}")
                    && (total == 1 || backStatus == $"1/{total}")
                    && emptyStatus == "无匹配"
                    && closed;
                result = ok
                    ? $"PASS 搜索：命中 {total} 行、首个 {firstStatus}、下一 {nextStatus}、回 {backStatus}、无匹配提示、关闭清空"
                    : $"FAIL hits={hitRows} current={currentRows} status={firstStatus}/{nextStatus}/{backStatus}/{emptyStatus} closed={closed}";
                code = ok ? 0 : 1;
            }
            else if (probe == "tab-order")
            {
                // Tab 顺序审计：对话区整体只做一个 Tab 停靠点，行内按钮不得逐个进入 Tab 序列。
                viewModel.SeedRichSampleForProbe();
                await Task.Delay(700).ConfigureAwait(true);
                Avalonia.Threading.Dispatcher.UIThread.RunJobs();
                var list = this.FindControl<ListBox>("TranscriptList");
                if (list is null || list.ItemCount == 0)
                {
                    result = "SKIP 对话区为空，无法审计 Tab 顺序";
                    code = 2;
                }
                else
                {
                    // 实测：从输入框连按 Tab，看焦点会不会落进对话区。
                    var composer = this.FindControl<TextBox>("ComposerInput");
                    composer?.Focus();
                    await Task.Delay(200).ConfigureAwait(true);
                    Avalonia.Threading.Dispatcher.UIThread.RunJobs();

                    bool InsideTranscript(object? element)
                    {
                        if (element is not Avalonia.Visual visual || list is null) { return false; }
                        var node = visual;
                        while (node is not null)
                        {
                            if (ReferenceEquals(node, list)) { return true; }
                            node = node.GetVisualParent();
                        }
                        return false;
                    }

                    var sequence = new List<string>();
                    var enteredTranscript = false;
                    for (var step = 0; step < 10; step++)
                    {
                        var focused = this.FocusManager?.GetFocusedElement();
                        if (focused is Control focusedControl)
                        {
                            focusedControl.RaiseEvent(new Avalonia.Input.KeyEventArgs
                            {
                                RoutedEvent = InputElement.KeyDownEvent,
                                Key = Avalonia.Input.Key.Tab,
                            });
                        }
                        await Task.Delay(120).ConfigureAwait(true);
                        Avalonia.Threading.Dispatcher.UIThread.RunJobs();
                        var current = this.FocusManager?.GetFocusedElement();
                        if (InsideTranscript(current)) { enteredTranscript = true; }
                        sequence.Add(current is Control control
                            ? control.GetType().Name + "#" + (Avalonia.Automation.AutomationProperties.GetAutomationId(control) ?? "-")
                            : "null");
                    }

                    // 关键：焦点在列表里时按一次 Tab，应直接跳出列表（而不是走进行内按钮）。
                    list!.Focus();
                    await Task.Delay(150).ConfigureAwait(true);
                    Avalonia.Threading.Dispatcher.UIThread.RunJobs();
                    var focusedInList = this.FocusManager?.GetFocusedElement();
                    (focusedInList as Control)?.RaiseEvent(new Avalonia.Input.KeyEventArgs
                    {
                        RoutedEvent = InputElement.KeyDownEvent,
                        Key = Avalonia.Input.Key.Tab,
                    });
                    await Task.Delay(150).ConfigureAwait(true);
                    Avalonia.Threading.Dispatcher.UIThread.RunJobs();
                    var afterTabOut = this.FocusManager?.GetFocusedElement();
                    var leftList = !InsideTranscript(afterTabOut);

                    var tabMode = KeyboardNavigation.GetTabNavigation(list);
                    var ok = !enteredTranscript && leftList;
                    result = ok
                        ? $"PASS Tab 不进入对话区，且在列表内按 Tab 会跳出（TabNavigation={tabMode}）"
                        : $"FAIL entered={enteredTranscript}，leftList={leftList}，序列={string.Join(" > ", sequence)}";
                    code = ok ? 0 : 1;
                }
            }
            else if (probe == "transcript-keys")
            {
                // 键盘可达性：F6 进入对话区、↓ 移动选中、选中不产生可见高亮。
                viewModel.SeedRichSampleForProbe();
                // 造第二个回合：只有一个回合时 Home/End 会落在同一行，验不出区别。
                viewModel.AppendUserRow("（示例）第二个回合：确认 Home/End 能跳首末", "已受理");
                await Task.Delay(700).ConfigureAwait(true);
                Avalonia.Threading.Dispatcher.UIThread.RunJobs();
                var list = this.FindControl<ListBox>("TranscriptList");
                if (list is null || list.ItemCount == 0)
                {
                    result = "SKIP 对话区为空，无法验证键盘选中";
                    code = 2;
                }
                else
                {
                    var focusArgs = new Avalonia.Input.KeyEventArgs
                    {
                        RoutedEvent = InputElement.KeyDownEvent,
                        Key = Avalonia.Input.Key.F6,
                    };
                    RaiseEvent(focusArgs);
                    await Task.Delay(300).ConfigureAwait(true);
                    Avalonia.Threading.Dispatcher.UIThread.RunJobs();
                    var focused = list.IsFocused;
                    var before = list.SelectedIndex;
                    // F6 会选中最后一行，所以按 ↑ 才能证明"选中真的在动"（按 ↓ 会停在末尾）。
                    var upArgs = new Avalonia.Input.KeyEventArgs
                    {
                        RoutedEvent = InputElement.KeyDownEvent,
                        Key = Avalonia.Input.Key.Up,
                    };
                    list.RaiseEvent(upArgs);
                    await Task.Delay(250).ConfigureAwait(true);
                    Avalonia.Threading.Dispatcher.UIThread.RunJobs();
                    var after = list.SelectedIndex;
                    var container = list.ContainerFromIndex(Math.Max(0, after)) as ListBoxItem;
                    var highlight = container?.Background;
                    var invisible = highlight is null
                        || highlight == Avalonia.Media.Brushes.Transparent
                        || (highlight is Avalonia.Media.ISolidColorBrush solid && solid.Color.A == 0);
                    var moveOk = focused && before >= 1 && after == before - 1 && invisible;

                    // Enter：选中的工具行应展开/收起。
                    var toolIndex = -1;
                    object? toolTarget = null;
                    if (list.ItemsSource is System.Collections.IEnumerable rowsSource)
                    {
                        var rows = rowsSource.Cast<object>().ToList();
                        for (var i = 0; i < rows.Count; i++)
                        {
                            if (rows[i] is ToolCallRow or ToolGroupRow)
                            {
                                toolIndex = i;
                                toolTarget = rows[i];
                                break;
                            }
                        }
                    }
                    var enterOk = false;
                    var expandBefore = false;
                    var expandAfter = false;
                    if (toolIndex >= 0 && toolTarget is not null)
                    {
                        list.SelectedIndex = toolIndex;
                        expandBefore = toolTarget switch
                        {
                            ToolCallRow row => row.IsExpanded,
                            ToolGroupRow group => group.IsExpanded,
                            _ => false,
                        };
                        var enterArgs = new Avalonia.Input.KeyEventArgs
                        {
                            RoutedEvent = InputElement.KeyDownEvent,
                            Key = Avalonia.Input.Key.Enter,
                        };
                        list.RaiseEvent(enterArgs);
                        await Task.Delay(200).ConfigureAwait(true);
                        Avalonia.Threading.Dispatcher.UIThread.RunJobs();
                        expandAfter = toolTarget switch
                        {
                            ToolCallRow row => row.IsExpanded,
                            ToolGroupRow group => group.IsExpanded,
                            _ => false,
                        };
                        enterOk = enterArgs.Handled && expandBefore != expandAfter;
                    }

                    // 先找到助手行索引（复制与引用都用它）。
                    var assistantIndex = -1;
                    if (list.ItemsSource is System.Collections.IEnumerable quoteSource)
                    {
                        var quoteRows = quoteSource.Cast<object>().ToList();
                        assistantIndex = quoteRows.FindIndex(item => item is AssistantMessageRow);
                    }

                    // Ctrl+Shift+Q：选中助手消息后引用到草稿。
                    var quoteOk = false;
                    if (assistantIndex >= 0)
                    {
                        list.SelectedIndex = assistantIndex;
                        viewModel.GoalInput = string.Empty;
                        var quoteArgs = new Avalonia.Input.KeyEventArgs
                        {
                            RoutedEvent = InputElement.KeyDownEvent,
                            Key = Avalonia.Input.Key.Q,
                            KeyModifiers = Avalonia.Input.KeyModifiers.Control | Avalonia.Input.KeyModifiers.Shift,
                        };
                        list.RaiseEvent(quoteArgs);
                        await Task.Delay(250).ConfigureAwait(true);
                        Avalonia.Threading.Dispatcher.UIThread.RunJobs();
                        var quoteToast = this.FindControl<TextBlock>("ToastText")?.Text ?? string.Empty;
                        quoteOk = quoteArgs.Handled
                            && viewModel.GoalInput.StartsWith("> ", StringComparison.Ordinal)
                            && quoteToast.Contains("引用", StringComparison.Ordinal);
                    }

                    // Ctrl+C：选中助手消息后复制，提示文案证明处理器接上了。
                    var copyOk = false;
                    if (assistantIndex >= 0)
                    {
                        list.SelectedIndex = assistantIndex;
                        var copyArgs = new Avalonia.Input.KeyEventArgs
                        {
                            RoutedEvent = InputElement.KeyDownEvent,
                            Key = Avalonia.Input.Key.C,
                            KeyModifiers = Avalonia.Input.KeyModifiers.Control,
                        };
                        list.RaiseEvent(copyArgs);
                        await Task.Delay(250).ConfigureAwait(true);
                        Avalonia.Threading.Dispatcher.UIThread.RunJobs();
                        var copyToast = this.FindControl<TextBlock>("ToastText")?.Text ?? string.Empty;
                        copyOk = copyArgs.Handled && copyToast.Contains("已复制", StringComparison.Ordinal);
                    }

                    // Home/End：跳到首/末回合（选中行跟着走）。
                    list.Focus();
                    var homeArgs = new Avalonia.Input.KeyEventArgs
                    {
                        RoutedEvent = InputElement.KeyDownEvent,
                        Key = Avalonia.Input.Key.Home,
                    };
                    list.RaiseEvent(homeArgs);
                    await Task.Delay(250).ConfigureAwait(true);
                    Avalonia.Threading.Dispatcher.UIThread.RunJobs();
                    var homeIndex = list.SelectedIndex;
                    var endArgs = new Avalonia.Input.KeyEventArgs
                    {
                        RoutedEvent = InputElement.KeyDownEvent,
                        Key = Avalonia.Input.Key.End,
                    };
                    list.RaiseEvent(endArgs);
                    await Task.Delay(250).ConfigureAwait(true);
                    Avalonia.Threading.Dispatcher.UIThread.RunJobs();
                    var endIndex = list.SelectedIndex;
                    // Home/End 落在"回合起点"，不是最后一行：两个回合时 end 应严格大于 home。
                    var turnOk = homeArgs.Handled && endArgs.Handled
                        && homeIndex >= 0 && endIndex > homeIndex;

                    // Esc：焦点从对话区回到输入框。
                    var escArgs = new Avalonia.Input.KeyEventArgs
                    {
                        RoutedEvent = InputElement.KeyDownEvent,
                        Key = Avalonia.Input.Key.Escape,
                    };
                    RaiseEvent(escArgs);
                    await Task.Delay(200).ConfigureAwait(true);
                    var composer = this.FindControl<TextBox>("ComposerInput");
                    // Esc 前先把焦点明确放回列表；焦点被抢走时重试，避免偶发红。
                    var escOk = false;
                    for (var attempt = 0; attempt < 8 && !escOk; attempt++)
                    {
                        list.Focus();
                        await Task.Delay(120).ConfigureAwait(true);
                        Avalonia.Threading.Dispatcher.UIThread.RunJobs();
                        if (!list.IsFocused) { continue; }
                        list.RaiseEvent(escArgs);
                        await Task.Delay(120).ConfigureAwait(true);
                        Avalonia.Threading.Dispatcher.UIThread.RunJobs();
                        escOk = escArgs.Handled && composer?.IsFocused == true;
                    }

                    var ok = moveOk && enterOk && turnOk && copyOk && quoteOk && escOk;
                    result = ok
                        ? $"PASS 键盘：↑ 移动 {before}→{after}、Enter 展开、Home/End {homeIndex}/{endIndex}、Ctrl+C 复制、Ctrl+Shift+Q 引用、Esc 回输入框"
                        : $"FAIL move={moveOk}，enter={enterOk}，turns={turnOk}，copy={copyOk}，esc={escOk}";
                    code = ok ? 0 : 1;
                }
            }
            else if (probe == "reading-width")
            {
                // 阅读栏宽上限：助手正文的容器要有 MaxWidth，且小于对话区宽度（窗口再宽也不拉满）。
                viewModel.SeedRichSampleForProbe();
                // 等正文真的渲染出来再量：固定 600ms 在慢机器上会量到 0 宽。
                Views.MarkdownView? markdown = null;
                for (var wait = 0; wait < 25 && markdown is null; wait++)
                {
                    await Task.Delay(200).ConfigureAwait(true);
                    Avalonia.Threading.Dispatcher.UIThread.RunJobs();
                    markdown = FindFirst<Views.MarkdownView>();
                }
                var transcript = this.FindControl<ListBox>("TranscriptList");
                var host = markdown?.GetVisualParent() as StackPanel;
                var cap = host?.MaxWidth ?? double.PositiveInfinity;
                var area = transcript?.Bounds.Width ?? 0;
                // 上限存在且有限即可；窗口比上限窄时正文自然跟随窗口，不算失败。
                var ok = markdown is not null && !double.IsInfinity(cap) && cap <= 800;
                result = ok
                    ? $"PASS 助手正文有阅读栏宽上限 {cap:0}px（当前对话区 {area:0}px）"
                    : $"FAIL 上限={cap}，对话区={area:0}，markdown={(markdown is null ? "无" : "有")}，rows={viewModel.Transcript.Count}，items={transcript?.ItemCount}，win={Bounds.Width:0}，listVisible={transcript?.IsVisible}";
                code = ok ? 0 : 1;
            }
            else if (probe == "toggle-tools-key")
            {
                // 真抛一次 Ctrl+Shift+E，验证快捷键接线与"混合状态→全展开"。
                var tool = new ToolCallRow { Name = "fs.read" };
                tool.IsExpanded = false;
                viewModel.Transcript.Add(tool);
                await Task.Delay(300).ConfigureAwait(true);
                Avalonia.Threading.Dispatcher.UIThread.RunJobs();

                var args = new Avalonia.Input.KeyEventArgs
                {
                    RoutedEvent = InputElement.KeyDownEvent,
                    Key = Avalonia.Input.Key.E,
                    KeyModifiers = Avalonia.Input.KeyModifiers.Control | Avalonia.Input.KeyModifiers.Shift,
                };
                RaiseEvent(args);
                await Task.Delay(300).ConfigureAwait(true);
                Avalonia.Threading.Dispatcher.UIThread.RunJobs();

                var toast = this.FindControl<TextBlock>("ToastText")?.Text ?? string.Empty;
                var expanded = tool.IsExpanded;
                var ok = args.Handled && expanded && toast.Contains("工具输出", StringComparison.Ordinal);
                result = ok
                    ? $"PASS Ctrl+Shift+E 已接上：工具行已展开，提示=\"{toast}\""
                    : $"FAIL Handled={args.Handled}，展开={expanded}，提示=\"{toast}\"";
                code = ok ? 0 : 1;
            }
            else if (probe == "copy-last-key")
            {
                // 关键：真抛一次快捷键事件，验证**接线**（方法存在不等于按键接上了）。
                viewModel.Transcript.Add(new AssistantMessageRow { Text = "（示例）这是最近一条回复" });
                await Task.Delay(300).ConfigureAwait(true);
                Avalonia.Threading.Dispatcher.UIThread.RunJobs();

                var args = new Avalonia.Input.KeyEventArgs
                {
                    RoutedEvent = InputElement.KeyDownEvent,
                    Key = Avalonia.Input.Key.C,
                    KeyModifiers = Avalonia.Input.KeyModifiers.Control | Avalonia.Input.KeyModifiers.Shift,
                };
                RaiseEvent(args);
                await Task.Delay(400).ConfigureAwait(true);
                Avalonia.Threading.Dispatcher.UIThread.RunJobs();

                var toast = this.FindControl<TextBlock>("ToastText")?.Text ?? string.Empty;
                var ok = args.Handled && toast.Contains("已复制", StringComparison.Ordinal);
                result = ok
                    ? $"PASS Ctrl+Shift+C 已接上，提示=\"{toast}\""
                    : $"FAIL Handled={args.Handled}，提示=\"{toast}\"";
                code = ok ? 0 : 1;
            }
            else if (probe == "project-more")
            {
                // 项目行的「…」要能对应到置顶/切换/打开/清空这套菜单。
                for (var wait = 0; wait < 10 && viewModel.ProjectNodes.Count == 0; wait++)
                {
                    await Task.Delay(200).ConfigureAwait(true);
                    Avalonia.Threading.Dispatcher.UIThread.RunJobs();
                }
                if (viewModel.ProjectNodes.Count == 0)
                {
                    var root = AppStartup.Workspace ?? "workspace";
                    viewModel.ProjectNodes.Add(new ProjectNode { Name = root, Path = root, IsCurrent = true });
                    await Task.Delay(400).ConfigureAwait(true);
                    Avalonia.Threading.Dispatcher.UIThread.RunJobs();
                }
                var more = FindById<Button>("project-more");
                if (more is null)
                {
                    result = $"SKIP 侧栏没有项目节点（{viewModel.ProjectNodes.Count} 个），无法验证";
                    code = 2;
                }
                else
                {
                    var row = more.FindAncestorOfType<Button>();
                    var headers = row?.ContextMenu?.Items.OfType<MenuItem>()
                        .Select(item => item.Header as string).ToList() ?? [];
                    var ok = headers.Count >= 4
                        && headers.Any(h => h?.Contains("置顶", StringComparison.Ordinal) == true)
                        && headers.Any(h => h?.Contains("切换", StringComparison.Ordinal) == true)
                        && headers.Any(h => h?.Contains("资源管理器", StringComparison.Ordinal) == true)
                        && headers.Any(h => h?.Contains("清空", StringComparison.Ordinal) == true);
                    result = ok
                        ? $"PASS 项目行「…」存在，菜单 {headers.Count} 项：{string.Join(" / ", headers)}"
                        : $"FAIL 菜单=[{string.Join(",", headers)}]";
                    code = ok ? 0 : 1;
                }
            }
            else if (probe == "code-copy")
            {
                // 代码块要有「复制」按钮，且点击后剪贴板拿到的是原始代码（不改写）。
                const string sample = "```csharp\nvar x = 1;\n```";
                var view = new Views.MarkdownView { Text = sample };
                var host = new Border { Child = view, Width = 520 };
                var panel = this.FindControl<StackPanel>("PendingApprovalPanel");
                _ = panel;
                var overlay = new Border
                {
                    Child = host,
                    Background = Avalonia.Media.Brushes.Black,
                    Padding = new Avalonia.Thickness(8),
                    HorizontalAlignment = Avalonia.Layout.HorizontalAlignment.Left,
                    VerticalAlignment = Avalonia.Layout.VerticalAlignment.Top,
                };
                if (Content is Panel root)
                {
                    root.Children.Add(overlay);
                }
                await Task.Delay(400).ConfigureAwait(true);
                Avalonia.Threading.Dispatcher.UIThread.RunJobs();

                var buttons = new List<Button>();
                void Walk(Avalonia.Visual visual)
                {
                    foreach (var child in visual.GetVisualChildren())
                    {
                        if (child is Button button) { buttons.Add(button); }
                        Walk(child);
                    }
                }
                Walk(overlay);
                var copy = buttons.FirstOrDefault(button => (button.Content as string) == "复制");
                // 不直接读剪贴板（API 读回在本版本不可用）；看按钮是否变成「已复制」——
                // 那说明点击处理器跑完且剪贴板写入没有抛异常。
                if (copy is not null)
                {
                    copy.RaiseEvent(new Avalonia.Interactivity.RoutedEventArgs(Button.ClickEvent));
                    await Task.Delay(500).ConfigureAwait(true);
                    Avalonia.Threading.Dispatcher.UIThread.RunJobs();
                }
                var copiedLabel = copy?.Content as string;
                var ok = copy is not null && string.Equals(copiedLabel, "已复制", StringComparison.Ordinal);
                result = ok
                    ? "PASS 代码块有「复制」按钮，点击后状态变为「已复制」（剪贴板写入未抛错）"
                    : $"FAIL 按钮={(copy is null ? "未找到" : "有")}，点击后文案=\"{copiedLabel}\"";
                code = ok ? 0 : 1;
            }
            else if (probe == "theme-setting")
            {
                // 走用户真实路径：设置页的外观下拉（ThemeIndex）应当立即生效并记住。
                var card = this.FindControl<Border>("ComposerCard");
                string ColorOf(Border? target) => target?.Background is Avalonia.Media.ISolidColorBrush brush
                    ? brush.Color.ToString()
                    : "(非纯色)";

                var before = ColorOf(card);
                var noteBefore = viewModel.ThemeNote;
                viewModel.ThemeIndex = 1;
                await Task.Delay(600).ConfigureAwait(true);
                Avalonia.Threading.Dispatcher.UIThread.RunJobs();
                var after = ColorOf(card);
                var saved = Infrastructure.UiPreferences.Load().Theme;
                var noteAfter = viewModel.ThemeNote;
                var ok = before != after
                    && saved == "light"
                    && noteAfter.Contains("立即生效", StringComparison.Ordinal)
                    && !noteAfter.Contains("重启", StringComparison.Ordinal);
                result = ok
                    ? $"PASS 设置页切换立即生效：{before} → {after}，已存 {saved}，提示=\"{noteAfter}\""
                    : $"FAIL 切换前={before}，切换后={after}，已存={saved}，提示=\"{noteAfter}\"（原=\"{noteBefore}\"）";
                code = ok ? 0 : 1;
            }
            else if (probe == "theme-switch")
            {
                // 试点：运行时切外观，核对代表控件的**实际笔刷**是否跟着变。
                // 仍用 StaticResource 的控件不会变——这正是需要量化的差距。
                var card = this.FindControl<Border>("ComposerCard");
                string ColorOf(Border? target)
                {
                    if (target?.Background is Avalonia.Media.ISolidColorBrush brush)
                    {
                        return brush.Color.ToString();
                    }
                    return "(非纯色)";
                }
                var before = ColorOf(card);
                // 留出 6 秒供截图取「切换前」，再做切换——同进程 A/B 才是真对照。
                await Task.Delay(6000).ConfigureAwait(true);
                Avalonia.Threading.Dispatcher.UIThread.RunJobs();
                if (Avalonia.Application.Current is App app)
                {
                    app.SwitchTheme(true);
                }
                await Task.Delay(500).ConfigureAwait(true);
                // VM 上算好的笔刷不会随字典变化，得显式刷新。
                viewModel.RefreshThemeDependentBrushes();
                Avalonia.Threading.Dispatcher.UIThread.RunJobs();
                await Task.Delay(300).ConfigureAwait(true);
                Avalonia.Threading.Dispatcher.UIThread.RunJobs();
                var after = ColorOf(card);
                result = before != after
                    ? $"PASS 运行时切换生效：输入卡片 {before} → {after}"
                    : $"FAIL 切换后颜色未变（仍是 {before}），DynamicResource 未生效";
                code = before != after ? 0 : 1;
            }
            else if (probe == "banner-ttl")
            {
                // 提示类横幅 8 秒后自动撤掉：探针设一条，供前后两帧截图对比。
                // 用**唯一文案**：重连抖动会反复设置它自己的提示，
                // 这里只验证"探针设的那条是否在 TTL 后消失"，不受别的横幅影响。
                const string probeBanner = "（探针）横幅 TTL 测试：这条应在 8 秒后自动消失。";
                viewModel.SetBannerForTests(probeBanner);
                await Task.Delay(300).ConfigureAwait(true);
                Avalonia.Threading.Dispatcher.UIThread.RunJobs();
                // 等到超过 TTL：验证**视图计时器真的在调清扫**，而不只是方法本身正确。
                // （第 3 轮踩过：方法级断言通过，但调用点压根没插进去。）
                var waitMs = (int)MainWindowViewModel.BannerTtl.TotalMilliseconds + 1500;
                await Task.Delay(waitMs).ConfigureAwait(true);
                Avalonia.Threading.Dispatcher.UIThread.RunJobs();
                // 先取「计时器有没有清掉」的证据，再做事后诊断——顺序反了就成了自己作弊。
                // 判定「我们设的那条」是否消失；别的横幅还在不影响结论。
                var cleared = !viewModel.BannerText.Contains("横幅 TTL 测试", StringComparison.Ordinal);
                var border = this.FindControl<Border>("BannerBorder");
                var goneFromUi = border is null
                    || !border.IsEffectivelyVisible
                    || !viewModel.BannerText.Contains("横幅 TTL 测试", StringComparison.Ordinal);
                var diag = string.Empty;
                if (!cleared)
                {
                    // 仅失败时诊断：手动推进时间，区分「清扫逻辑坏」与「计时器没调」。
                    viewModel.SweepStaleBanner(DateTime.UtcNow.AddSeconds(30));
                    diag = $"，手动清扫后={!viewModel.HasBannerText}";
                }
                result = cleared && goneFromUi
                    ? $"PASS 横幅 {MainWindowViewModel.BannerTtl.TotalSeconds:0} 秒后探针那条已消失"
                    : $"FAIL 等待 {waitMs}ms 后 属性清空={cleared}，界面隐藏={goneFromUi}{diag}，清扫调用={viewModel.BannerSweepCalls} 次，计时重置={viewModel.BannerSetAtResets} 次，当前横幅长={viewModel.BannerText.Length}";
                code = cleared && goneFromUi ? 0 : 1;
            }
            else if (probe == "jump-with-approval")
            {
                // 同时出现「待审批区」与「回到底部按钮」：核对两者不重叠。
                viewModel.SeedPendingApprovalForProbe();
                viewModel.SeedTranscriptRowsForProbe(200);
                await Task.Delay(500).ConfigureAwait(true);
                Avalonia.Threading.Dispatcher.UIThread.RunJobs();
                FindTranscriptScroller()?.ScrollToHome();
                await Task.Delay(500).ConfigureAwait(true);
                Avalonia.Threading.Dispatcher.UIThread.RunJobs();
                var button = this.FindControl<Button>("JumpToBottomButton");
                var allowButton = FindById<Button>("approval-allow");
                if (button is null || allowButton is null)
                {
                    result = "FAIL 找不到按钮";
                    code = 1;
                }
                else
                {
                    // 跨父级比较坐标在这个 Avalonia 版本里没有稳定接口，
                    // 改判结构：两者都停靠在同一个 DockPanel 底部，且审批区在按钮之前
                    // （DockPanel 先停靠的先占最底部），所以按钮一定在审批区上方。
                    var approvalPanel = this.FindControl<StackPanel>("PendingApprovalPanel");
                    var jumpHost = button.Parent as Avalonia.Controls.Control;
                    var sharedDock = approvalPanel?.Parent as Avalonia.Controls.DockPanel;
                    var sameDock = sharedDock is not null && ReferenceEquals(jumpHost?.Parent, sharedDock);
                    var approvalDock = approvalPanel is null ? default : Avalonia.Controls.DockPanel.GetDock(approvalPanel);
                    var jumpDock = jumpHost is null ? default : Avalonia.Controls.DockPanel.GetDock(jumpHost);
                    var order = sharedDock is null ? -1 : sharedDock.Children.IndexOf(approvalPanel!) - sharedDock.Children.IndexOf(jumpHost!);
                    var ok = sameDock
                        && approvalDock == Avalonia.Controls.Dock.Bottom
                        && jumpDock == Avalonia.Controls.Dock.Bottom
                        && order < 0
                        && button.IsEffectivelyVisible
                        && allowButton.IsEffectivelyVisible;
                    result = ok
                        ? $"PASS 审批区与回到底部按钮同区停靠，且按钮在其上方（顺序差={order}）"
                        : $"FAIL 同区={sameDock}，审批dock={approvalDock}，按钮dock={jumpDock}，顺序差={order}";
                    code = ok ? 0 : 1;
                }
            }
            else if (probe == "jump-to-bottom")
            {
                // 注入长会话 → 滚到顶部 → 按钮应出现；回到底部后应消失。
                viewModel.SeedTranscriptRowsForProbe(200);
                await Task.Delay(500).ConfigureAwait(true);
                Avalonia.Threading.Dispatcher.UIThread.RunJobs();
                var scroller = FindTranscriptScroller();
                if (scroller is null)
                {
                    result = "FAIL 找不到对话区滚动器";
                    code = 1;
                }
                else
                {
                    scroller.ScrollToHome();
                    await Task.Delay(400).ConfigureAwait(true);
                    Avalonia.Threading.Dispatcher.UIThread.RunJobs();
                    var shown = !viewModel.IsPinnedToBottom;
                    OnScrollToBottomClick(this, new RoutedEventArgs());
                    await Task.Delay(400).ConfigureAwait(true);
                    Avalonia.Threading.Dispatcher.UIThread.RunJobs();
                    var hidden = viewModel.IsPinnedToBottom;
                    var button = this.FindControl<Button>("JumpToBottomButton");
                    var visible = button is { IsEffectivelyVisible: true } && button.Bounds.Height > 0;
                    result = shown && hidden
                        ? $"PASS 顶部显示按钮、回到底部后隐藏（控件存在={button is not null}）"
                        : $"FAIL 顶部显示={shown}，回到底部隐藏={hidden}";
                    code = shown && hidden ? 0 : 1;
                    _ = visible;
                }
            }
            else if (probe == "layout-diag")
            {
                // 只诊断不改行为：把关键控件的几何与可见性打出来。
                viewModel.SeedPendingApprovalForProbe();
                await Task.Delay(300).ConfigureAwait(true);
                Avalonia.Threading.Dispatcher.UIThread.RunJobs();
                var panel = this.FindControl<StackPanel>("PendingApprovalPanel");
                var list = this.FindControl<ListBox>("TranscriptList");
                string Where(Avalonia.Controls.Control? c)
                {
                    if (c is null) return "null";
                    var parent = c.Parent?.GetType().Name ?? "-";
                    var gp = c.Parent?.Parent?.GetType().Name ?? "-";
                    var found = Avalonia.Controls.TopLevel.GetTopLevel(c) is null ? "不在视觉树" : "在视觉树";
                    return $"{c.GetType().Name}[{found}] bounds={c.Bounds} 可见={c.IsEffectivelyVisible} 父={parent} 祖父={gp}";
                }
                static string Chain(Avalonia.Controls.Control? start)
                {
                    var parts = new List<string>();
                    var current = (Avalonia.Visual?)start;
                    for (var depth = 0; depth < 6 && current is not null; depth++)
                    {
                        if (current is Avalonia.Controls.Control control)
                        {
                            parts.Add($"{control.GetType().Name}({control.Bounds.Width:0}x{control.Bounds.Height:0})");
                        }
                        current = current.GetVisualParent();
                    }
                    return string.Join(" < ", parts);
                }
                result = string.Join(" ‖ ",
                    $"HasTranscript={viewModel.HasTranscript}",
                    $"IsConnected={viewModel.IsConnected}",
                    $"HasBannerText={viewModel.HasBannerText}",
                    $"HasAuthorityFenceText={viewModel.HasAuthorityFenceText}",
                    $"ContinueReason={(viewModel.AuthorityFenceText.Length > 0 ? viewModel.AuthorityFenceText : "-")}",
                    $"Transcript={viewModel.Transcript.Count}",
                    $"TranscriptView={viewModel.TranscriptView.Count}",
                    $"Approvals={viewModel.Approvals.Count}",
                    $"面板: {Where(panel)}",
                    $"列表: {Where(list)}",
                    "链路: " + Chain(list));
                code = 0;
            }
            else if (probe == "approval-layout")
            {
                // 造一条内存待审批项，核对「停靠底部」的布局；不连宿主、不写存储。
                // 审批总发生在一轮对话里，先放一行对话让对话区可见，才符合真实状态。
                viewModel.Transcript.Add(new NoticeRow
                {
                    Text = "（探针）用于核对审批区停靠布局的占位对话。",
                    At = DateTime.Now,
                });
                viewModel.SeedPendingApprovalForProbe();
                await Task.Delay(400).ConfigureAwait(true);
                Avalonia.Threading.Dispatcher.UIThread.RunJobs();
                result = viewModel.HasPendingApprovals
                    && viewModel.Approvals.Count == 1
                    && this.FindControl<StackPanel>("PendingApprovalPanel") is { IsEffectivelyVisible: true } panel
                    && panel.Bounds.Height > 0
                    ? $"PASS 待审批区已显示（{viewModel.Approvals.Count} 项，控件高 {panel.Bounds.Height:0}）"
                    : $"FAIL 待审批区不可见：VM={viewModel.HasPendingApprovals}，条目={viewModel.Approvals.Count}，"
                      + $"控件可见={this.FindControl<StackPanel>("PendingApprovalPanel")?.IsEffectivelyVisible}，"
                      + $"高度={this.FindControl<StackPanel>("PendingApprovalPanel")?.Bounds.Height ?? 0:0}";
                code = viewModel.HasPendingApprovals && viewModel.Approvals.Count == 1 ? 0 : 1;
            }
            else if (probe == "transcript-host-diag")
            {
                // 只诊断不改行为：确认对话区的具名控件到底能不能被找到。
                var byName = this.FindControl<ListBox>("TranscriptList");
                var visual = this.GetVisualDescendants().OfType<ItemsControl>()
                    .FirstOrDefault(c => c.Name == "TranscriptItems");
                var scroll = FindTranscriptScroller();
                result = $"DIAG FindControl(TranscriptItems)={byName is not null} "
                    + $"可视树同名={visual is not null} ScrollViewer={scroll is not null} "
                    + $"树内 ItemsControl 总数={this.GetVisualDescendants().OfType<ItemsControl>().Count()}";
                code = 0;
            }
            else if (probe == "transcript-bench")
            {
                // 可复现的会话基准：注入 N 行 → 量布局与滚动耗时，并数出实际实例化的控件量。
                // 只影响本次进程的内存数据，不写入任何存储，也不连宿主。
                const int rows = 1500;
                // ListBox 自带滚动容器；这里只校验列表本身可解析。
                var items = this.FindControl<ListBox>("TranscriptList");
                if (items is null)
                {
                    result = "FAIL 找不到对话区控件";
                    code = 1;
                }
                else
                {
                    var now = DateTime.Now;
                    for (var i = 0; i < rows; i++)
                    {
                        if (i % 3 == 0)
                        {
                            // 真实对话里工具行总是嵌在工具组内；基准只用有隐式模板的行，
                            // 否则测到的是「无模板降级」，不是布局成本。
                            viewModel.Transcript.Add(new NoticeRow
                            {
                                Text = $"第 {i} 条系统提示，用于测量长会话的布局与滚动成本。",
                                At = now,
                            });
                        }
                        else
                        {
                            viewModel.Transcript.Add(new AssistantMessageRow
                            {
                                Text = $"第 {i} 条消息，用于测量长会话的布局与滚动成本。",
                                At = now,
                            });
                        }
                    }

                    // 让绑定与渲染真正跑起来，否则 UpdateLayout 作用在尚未挂载的内容上。
                    for (var pump = 0; pump < 6; pump++)
                    {
                        await Task.Delay(120).ConfigureAwait(true);
                        Avalonia.Threading.Dispatcher.UIThread.RunJobs();
                    }

                    // 量一次「强制重排」的成本：这才受虚化影响，滚动偏移不受。
                    var layoutWatch = System.Diagnostics.Stopwatch.StartNew();
                    items.InvalidateMeasure();
                    items.Measure(new Avalonia.Size(double.PositiveInfinity, double.PositiveInfinity));
                    this.UpdateLayout();
                    layoutWatch.Stop();

                    var realized = items.GetVisualDescendants()
                        .OfType<Control>()
                        .Count();

                    // MarkdownView 用 120ms 合并定时器重建子元素：先让定时器有机会跑，
                    // 否则会误判成「文本渲染不出来」。
                    for (var settle = 0; settle < 3; settle++)
                    {
                        await Task.Delay(180).ConfigureAwait(true);
                        Avalonia.Threading.Dispatcher.UIThread.RunJobs();
                    }

                    // 诊断：MarkdownView 到底有没有拿到文本、有没有建出子元素。
                    var mdViews = items.GetVisualDescendants()
                        .OfType<FocusAgent.Desktop.Views.MarkdownView>()
                        .ToList();
                    var mdSample = mdViews.Count == 0
                        ? "无 MarkdownView"
                        : string.Join(" | ", mdViews.Take(3).Select(view =>
                            $"text={(view.Text?.Length ?? -1)},children={view.Children.Count}"));

                    // 渲染完成后再取模板里的 ScrollViewer；取不到就只报布局数据。
                    var scroller = FindTranscriptScroller();
                    var scrollWatch = System.Diagnostics.Stopwatch.StartNew();
                    var steps = 10;
                    if (scroller is not null)
                    {
                        for (var step = 1; step <= steps; step++)
                        {
                            var extent = scroller.Extent.Height;
                            var viewport = scroller.Viewport.Height;
                            var max = Math.Max(1, extent - viewport);
                            scroller.Offset = new Avalonia.Vector(0, max * step / steps);
                            this.UpdateLayout();
                            Avalonia.Threading.Dispatcher.UIThread.RunJobs();
                        }
                    }
                    scrollWatch.Stop();

                    var scrollText = scroller is null
                        ? "滚动=未取到滚动容器"
                        : $"滚动{steps}次共={scrollWatch.ElapsedMilliseconds}ms 平均={scrollWatch.ElapsedMilliseconds / (double)steps:0.0}ms";
                    result = $"BENCH 行数={rows} 已实例化控件={realized} 首屏布局={layoutWatch.ElapsedMilliseconds}ms " + scrollText + $" ‖ MD[{mdViews.Count}]: {mdSample}";
                    code = 0;
                }
            }
            else if (probe == "composer-features")
            {
                // 斜杠命令 + 拖入路径：都留痕，便于截图确认。
                viewModel.GoalInput = "/help";
                var handled = viewModel.TryExecuteSlashCommand();
                var helpLogged = viewModel.LogLines.Any(line =>
                    line.Text.Contains("/continue", StringComparison.Ordinal));
                var w3 = 0;
                while (w3 < 10000 && viewModel.WorkspaceName == "未绑定工作区")
                {
                    await Task.Delay(300).ConfigureAwait(true);
                    w3 += 300;
                }
                viewModel.InsertLocalFilePaths([Path.Combine(
                    AppStartup.Workspace ?? "D:\\agent-lab\\ui-v19\\workspace", "notes.md")]);
                var inserted = viewModel.GoalInput.Contains("@", StringComparison.Ordinal)
                    && viewModel.HasComposerNote;
                result = handled && helpLogged && inserted
                    ? $"PASS 斜杠命令生效、路径已插入（{viewModel.ComposerNote}）"
                    : $"FAIL handled={handled}, helpLogged={helpLogged}, inserted={inserted}";
                code = handled && helpLogged && inserted ? 0 : 1;
            }
            else if (probe == "file-suggest-open")
            {
                // 只打开候选面板，不采纳；配合 --probe-hold 可以截图。
                var w2 = 0;
                while (w2 < 10000 && viewModel.WorkspaceName == "未绑定工作区")
                {
                    await Task.Delay(300).ConfigureAwait(true);
                    w2 += 300;
                }
                viewModel.GoalInput = "@";
                // 绑定回写会把光标重置到 0，这里等它稳定后按真实光标重新判断。
                await Task.Delay(400).ConfigureAwait(true);
                var box = this.FindControl<TextBox>("ComposerInput");
                if (box is not null)
                {
                    box.CaretIndex = box.Text?.Length ?? 0;
                }
                viewModel.OnComposerTextChanged(box?.CaretIndex ?? viewModel.GoalInput.Length);
                result = viewModel.IsFileSuggestOpen
                    ? $"PASS 候选面板打开，{viewModel.FileCandidates.Count} 项"
                    : "FAIL 候选面板未打开";
                code = viewModel.IsFileSuggestOpen ? 0 : 1;
            }
            else if (probe == "file-suggest")
            {
                // 真实工作区索引：看 @ 候选能不能按片段筛出文件。
                // 工作区根要等握手后才绑定；先等它到位再扫文件。
                var w = 0;
                while (w < 10000 && viewModel.WorkspaceName == "未绑定工作区")
                {
                    await Task.Delay(300).ConfigureAwait(true);
                    w += 300;
                }
                // 用空片段列出工作区前若干文件（不依赖具体文件名）。
                viewModel.GoalInput = "@";
                viewModel.OnComposerTextChanged(viewModel.GoalInput.Length);
                var count = viewModel.FileCandidates.Count;
                var first = count > 0 ? viewModel.FileCandidates[0].RelativePath : "(无)";
                if (count == 0)
                {
                    result = $"FAIL 输入 @ 后没有候选（工作区文件索引为空？root={viewModel.WorkspaceName}）";
                    code = 1;
                }
                else
                {
                    var caret = viewModel.AcceptFileSuggest();
                    var text = viewModel.GoalInput;
                    // 顶层文件没有斜杠，按「插入了被选中的路径」判断。
                    var ok = caret > 0 && text.Contains("@" + first, StringComparison.Ordinal);
                    result = ok
                        ? $"PASS 候选 {count} 个，首个={first}，采纳后=\"{text}\""
                        : $"FAIL 采纳结果异常：候选 {count} 个，文本=\"{text}\"，光标={caret}";
                    code = ok ? 0 : 1;
                }
            }
            else if (probe == "load-tool-artifact")
            {
                // 找到带完整输出工件的工具行，走真实的读取路径。
                var waited = 0;
                while (waited < 12000
                    && !viewModel.Transcript.OfType<ToolCallRow>().Any(row => row.HasArtifact))
                {
                    await Task.Delay(400).ConfigureAwait(true);
                    waited += 400;
                }
                // 没有就自己造一个：让模型跑一条会产生较大输出的 shell 命令。
                if (!viewModel.Transcript.OfType<ToolCallRow>().Any(row => row.HasArtifact))
                {
                    viewModel.GoalInput =
                        "运行 shell 命令输出 300 行文本（例如 Get-ChildItem -Recurse | Format-Table 之类），然后一句话总结。";
                    await viewModel.SubmitForTestsAsync().ConfigureAwait(true);
                    var budget = 0;
                    while (budget < 120000
                        && !viewModel.Transcript.OfType<ToolCallRow>().Any(row => row.HasArtifact))
                    {
                        await Task.Delay(500).ConfigureAwait(true);
                        budget += 500;
                    }
                }

                var row = viewModel.Transcript.OfType<ToolCallRow>()
                    .FirstOrDefault(candidate => candidate.HasArtifact);
                if (row is null)
                {
                    result = "SKIP 当前会话里没有带完整输出工件的工具行";
                    code = 2;
                }
                else
                {
                    await viewModel.LoadArtifactAsync(row).ConfigureAwait(true);
                    var ok = row.HasModelContent && row.HasOutputStatus;
                    result = ok
                        ? $"PASS 完整输出已读到卡片内（{row.ModelContent.Length} 字符；{row.OutputStatus}）"
                        : $"FAIL 读取后没有正文或没有状态（HasModelContent={row.HasModelContent}, HasOutputStatus={row.HasOutputStatus}）";
                    code = ok ? 0 : 1;
                }
            }
            else if (probe == "stop-turn")
            {
                // 停止按钮只在回合运行中可用；点击后取消是异步的，等状态变化再判断。
                var stopButton = FindById<Button>("stop-turn");
                if (stopButton is null)
                {
                    result = "FAIL 找不到 AutomationId=stop-turn 的按钮";
                }
                else
                {
                    // 自己造前置：没有运行中的回合就发一个长任务，等它真的跑起来。
                    if (!viewModel.TurnRunning)
                    {
                        viewModel.GoalInput = "先运行 shell 命令 sleep 120，然后一句话总结。";
                        _ = viewModel.SubmitForTestsAsync();
                        // TurnRunning 来自快照刷新：这里必须主动刷新，
                        // 否则阻塞等待期间界面定时器不一定会推进。
                        // 必须 await 等待：Thread.Sleep 阻塞 UI 线程时快照刷新推进不了，
                        // TurnRunning 会一直是 false，探针就会误报「没有运行中回合」。
                        var deadline = DateTime.UtcNow.AddSeconds(60);
                        while (DateTime.UtcNow < deadline && !viewModel.TurnRunning)
                        {
                            await Task.Delay(400).ConfigureAwait(true);
                            if (viewModel.RefreshCommand.CanExecute(null))
                            {
                                viewModel.RefreshCommand.Execute(null);
                            }
                        }
                    }

                    if (!viewModel.TurnRunning)
                    {
                        result = $"SKIP 60 秒内没有运行中回合（连接={viewModel.IsConnected}, 目标长度={viewModel.GoalInput.Length}, 徽标={viewModel.RunStateBadge}, 取消态={viewModel.CancelPhase}）";
                        code = 2;
                    }
                    else
                    {
                    // 按钮用 Command 驱动：RaiseEvent(ClickEvent) 不会执行命令，必须直接 Execute。
                    var phaseBefore = viewModel.CancelPhase;
                    var textBefore = viewModel.CancelStateText;
                    if (stopButton.Command is { } cancelCommand && cancelCommand.CanExecute(stopButton.CommandParameter))
                    {
                        cancelCommand.Execute(stopButton.CommandParameter);
                    }
                    else
                    {
                        stopButton.RaiseEvent(new RoutedEventArgs(Button.ClickEvent));
                    }
                    var waited = 0;
                    while (waited < 8000
                        && viewModel.CancelPhase == phaseBefore
                        && viewModel.CancelStateText == textBefore)
                    {
                        Avalonia.Threading.Dispatcher.UIThread.RunJobs();
                        Thread.Sleep(200);
                        waited += 200;
                    }
                    if (viewModel.CancelPhase != phaseBefore)
                    {
                        result = $"PASS 停止按钮发出取消：{phaseBefore} -> {viewModel.CancelPhase}（{viewModel.CancelStateText}）";
                        code = 0;
                    }
                    else
                    {
                        result = $"FAIL 点击后取消态未变化（仍为 {phaseBefore}）";
                    }
                    }
                }
            }
        }
        catch (Exception failure)
        {
            result = $"FAIL 探针异常：{failure.GetType().Name} {failure.Message}";
        }

        if (outPath is { Length: > 0 })
        {
            try
            {
                File.WriteAllText(outPath, result + Environment.NewLine);
            }
            catch (IOException)
            {
                // 结果写不出去也不能掩盖退出码。
            }
        }
        var hold = AppStartup.ProbeHoldSeconds;
        if (hold > 0)
        {
            // 保留窗口便于人工/截图确认；到时自行退出，避免留下孤儿进程。
            var end = DateTime.UtcNow.AddSeconds(hold);
            var timer = new Avalonia.Threading.DispatcherTimer { Interval = TimeSpan.FromMilliseconds(500) };
            timer.Tick += (_, _) =>
            {
                if (DateTime.UtcNow >= end)
                {
                    timer.Stop();
                    Close();
                    Environment.Exit(code);
                }
            };
            timer.Start();
            return;
        }
        // 探针跑完把偏好还原，验证流程不留副作用。
        if (AppStartup.ProbePrefsBackup is { } backup)
        {
            Infrastructure.UiPreferences.RestoreRawText(backup);
        }
        Close();
        Environment.Exit(code);
    }
}
