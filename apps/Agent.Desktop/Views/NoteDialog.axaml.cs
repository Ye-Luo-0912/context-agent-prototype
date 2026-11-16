using Avalonia.Controls;
using Avalonia.Interactivity;

namespace FocusAgent.Desktop.Views;

/// <summary>
/// 本机备注编辑框。
///
/// 返回语义：保存返回文本；「清除」返回空字符串（明确表示清空）；
/// 取消或直接关闭返回 null（不修改）。区分「清空」与「取消」是刻意的，
/// 否则用户无法用空输入表达清除。
/// </summary>
public partial class NoteDialog : Window
{
    public NoteDialog()
    {
        InitializeComponent();
    }

    public NoteDialog(string? current) : this()
    {
        var input = this.FindControl<TextBox>("NoteInput");
        if (input is not null)
        {
            input.Text = current ?? string.Empty;
            input.Focus();
            input.SelectAll();
        }
    }

    private void OnSave(object? sender, RoutedEventArgs e) =>
        Close(this.FindControl<TextBox>("NoteInput")?.Text ?? string.Empty);

    private void OnClear(object? sender, RoutedEventArgs e) => Close(string.Empty);

    private void OnCancel(object? sender, RoutedEventArgs e) => Close(null);
}
