using System;
using System.Runtime.InteropServices;
using System.Threading;
using System.Windows.Forms;

namespace FrpClient
{
    internal static class Program
    {
        [DllImport("shcore.dll")]
        private static extern int SetProcessDpiAwareness(int value);

        [STAThread]
        private static void Main()
        {
            bool createdNew;
            using (var mutex = new Mutex(true, "Local\\FrpClientCSharpXiaoen", out createdNew))
            {
                if (!createdNew)
                {
                    MessageBox.Show("FRP 客户端已经在运行了。", AppInfo.Name,
                        MessageBoxButtons.OK, MessageBoxIcon.Information);
                    return;
                }

                try { SetProcessDpiAwareness(1); } catch { }

                Application.EnableVisualStyles();
                Application.SetCompatibleTextRenderingDefault(false);
                Application.ThreadException += (s, e) =>
                    MessageBox.Show(e.Exception.Message, "出错了", MessageBoxButtons.OK, MessageBoxIcon.Error);
                Application.Run(new MainForm());
            }
        }
    }
}
