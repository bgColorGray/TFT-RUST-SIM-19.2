using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Runtime.InteropServices;
using System.Text;

class DiagTool {
 [DllImport("kernel32.dll", CharSet=CharSet.Unicode, SetLastError=true)] static extern IntPtr OpenFileMappingW(int access, bool inherit, string name);
 [DllImport("kernel32.dll")] static extern IntPtr MapViewOfFile(IntPtr h, int access, int hi, int lo, IntPtr size);
 [DllImport("kernel32.dll")] static extern bool UnmapViewOfFile(IntPtr p);
 [DllImport("kernel32.dll")] static extern bool CloseHandle(IntPtr h);
 [DllImport("kernel32.dll")] static extern IntPtr CreateToolhelp32Snapshot(uint flags, uint pid);
 [DllImport("kernel32.dll", CharSet=CharSet.Unicode)] static extern bool Module32First(IntPtr s, ref MODULEENTRY32 me);
 [DllImport("kernel32.dll", CharSet=CharSet.Unicode)] static extern bool Module32Next(IntPtr s, ref MODULEENTRY32 me);
 [DllImport("shell32.dll")] static extern bool IsUserAnAdmin();

 [StructLayout(LayoutKind.Sequential, CharSet=CharSet.Unicode)] struct MODULEENTRY32 { public uint dwSize; public uint th32ModuleID; public uint th32ProcessID; public uint GlblcntUsage; public uint ProccntUsage; public IntPtr modBaseAddr; public uint modBaseSize; public IntPtr hModule; [MarshalAs(UnmanagedType.ByValTStr, SizeConst=256)] public string szModule; [MarshalAs(UnmanagedType.ByValTStr, SizeConst=260)] public string szExePath; }

 static List<string> lines = new List<string>();
 static void P(string s){ lines.Add(s); Console.WriteLine(s); }

 static void CheckMapping(string name, int readSize){
  IntPtr h=OpenFileMappingW(4,false,name);
  if(h==IntPtr.Zero){ P("  [共享内存] " + name + " -> 不存在 (错误码 " + Marshal.GetLastWin32Error() + ")"); return; }
  IntPtr p=MapViewOfFile(h,4,0,0,(IntPtr)readSize);
  if(p==IntPtr.Zero){ P("  [共享内存] " + name + " -> 存在但映射失败 (错误码 " + Marshal.GetLastWin32Error() + ")"); CloseHandle(h); return; }
  byte[] buf=new byte[readSize]; Marshal.Copy(p,buf,0,readSize);
  UnmapViewOfFile(p); CloseHandle(h);
  if(name=="wanjiadata" && buf.Length>=16){
   uint pid=BitConverter.ToUInt32(buf,0);
   ulong g1=BitConverter.ToUInt64(buf,8);
   P("  [共享内存] wanjiadata 存在! 玩家id=" + pid + " 场上Grid=0x" + g1.ToString("X") + (pid==0 ? " (全0 = DLL还没写好数据)" : " (有数据)"));
  } else if(name=="kuaizhao"){
   int st=BitConverter.ToInt32(buf,0);
   // 玩家0 在 offset 8，玩家标识 uint32@8, 名称 wchar[50]@12, 棋子@8+128
   uint p0id=BitConverter.ToUInt32(buf,8);
   int nonEmpty=0;
   for(int k=0;k<20;k++){
     int cb=8 + 128 + k*568;
     ulong addr=BitConverter.ToUInt64(buf,cb);
     if(addr!=0) nonEmpty++;
   }
   P("  [共享内存] kuaizhao 存在! 游戏状态=" + st + " 玩家0标识=" + p0id + " 玩家0棋子槽非空数(粗扫)=" + nonEmpty);
  } else {
   P("  [共享内存] " + name + " 存在!");
  }
 }

 static void Main(){
  Console.OutputEncoding=Encoding.UTF8;
  P("===== TFT_Gwen 免卡版 诊断报告 " + DateTime.Now.ToString("yyyy-MM-dd HH:mm:ss") + " =====");
  P("当前是否管理员权限运行: " + IsUserAnAdmin() + " | OS: " + Environment.OSVersion.VersionString);
  P("--- 1. C:\\TFT_Gwen 关键文件检查 ---");
  string[] must={"aaa.exe","JCC.exe","ccc.exe","JCCcc.exe","inject_helper.exe"};
  foreach(var m in must){
   string p=Path.Combine(@"C:\TFT_Gwen",m);
   if(File.Exists(p)){ var fi=new FileInfo(p); P("  " + m + " 存在, 大小=" + fi.Length + ", 修改时间=" + fi.LastWriteTime.ToString("MM-dd HH:mm:ss")); }
   else P("  [缺失!] " + m + " 不存在（可能被杀毒软件隔离删除了！）");
  }

  P("--- 2. 进程检查 ---");
  string[] tnames={"TFTTencentClient-Win64-Shipping","TFTClient-Win64-Shipping","jkchess_hd","aaa","JCC","bbb"};
  foreach(var n in tnames){
   var ps=Process.GetProcessesByName(n);
   foreach(var p in ps){
     string modInfo="";
     try{
       IntPtr snap=CreateToolhelp32Snapshot(0x18u,(uint)p.Id);
       MODULEENTRY32 me=new MODULEENTRY32(); me.dwSize=(uint)Marshal.SizeOf(typeof(MODULEENTRY32));
       List<string> found=new List<string>(); int total=0;
       if(Module32First(snap,ref me)){
         do { total++; string mn=me.szModule.ToLower(); if(mn.Contains("ccc")) found.Add(me.szModule+"@0x"+me.modBaseAddr.ToInt64().ToString("X")); } while(Module32Next(snap,ref me));
       }
       CloseHandle(snap);
       modInfo = " 模块总数=" + total + " ccc模块=[" + string.Join(", ", found) + "]";
     }catch(Exception e){ modInfo=" 读取模块失败: "+e.Message; }
     P("  进程 " + p.ProcessName + " PID=" + p.Id + " 窗口标题=[" + p.MainWindowTitle + "]" + modInfo);
   }
   if(ps.Length==0) P("  进程 " + n + " 未运行");
  }

  P("--- 3. 共享内存块检查 ---");
  CheckMapping("wanjiadata", 64);
  CheckMapping("kuaizhao", 8000);
  CheckMapping("shop", 1024);
  CheckMapping("denglu", 512);
  CheckMapping("diaocall", 256);

  P("--- 4. 最近日志 ---");
  try{
   string[] logs={@"C:\TFT_Gwen\log\nocard_launcher.log"};
   foreach(var l in logs){
     if(File.Exists(l)){ P("== " + l + " 末尾:"); string[] ls=File.ReadAllLines(l,Encoding.UTF8); for(int i=Math.Max(0,ls.Length-20);i<ls.Length;i++) P("  "+ls[i]); }
   }
   string logDir=@"C:\TFT_Gwen\log";
   if(Directory.Exists(logDir)){
     var bbbLogs=Directory.GetFiles(logDir,"bbb_*.txt");
     Array.Sort(bbbLogs);
     if(bbbLogs.Length>0){ P("最近的 bbb 日志: " + bbbLogs[bbbLogs.Length-1]); }
     string[] tftLogs=Directory.GetFiles(logDir,"TFT_*.txt");
     Array.Sort(tftLogs);
     for(int k=Math.Max(0,tftLogs.Length-3);k<tftLogs.Length;k++){
       P("== " + tftLogs[k] + " ==");
       P(File.ReadAllText(tftLogs[k], Encoding.UTF8));
     }
   }
   string fault=@"C:\TFT_Gwen\log\fault.txt";
   if(File.Exists(fault)){ P("== fault.txt 末尾 =="); string[] ls=File.ReadAllLines(fault); for(int i=Math.Max(0,ls.Length-15);i<ls.Length;i++) P("  "+ls[i]); }
  }catch(Exception e){ P("读日志异常: "+e.Message); }

  string outPath=Path.Combine(AppDomain.CurrentDomain.BaseDirectory, "diagnose_result.txt");
  try { File.WriteAllLines(outPath, lines.ToArray(), Encoding.UTF8); P("\n完整报告已保存到: " + outPath); } catch {}
  Console.WriteLine("\n按任意键退出...");
  try { Console.ReadKey(); } catch {}
 }
}
