using System.Reflection;
using Xunit;

Assembly tests = Assembly.Load("AudioSync.Control.Tests");
bool runSkipped = Environment.GetEnvironmentVariable("AUDIOSYNC_RUN_SKIPPED_TESTS") == "1";
int passed = 0, failed = 0, skipped = 0;
foreach (Type type in tests.GetTypes().Where(t => t.IsClass && t.IsPublic && !t.IsAbstract).OrderBy(t => t.FullName))
{
    foreach (MethodInfo method in type.GetMethods(BindingFlags.Public | BindingFlags.Instance | BindingFlags.Static).OrderBy(m => m.Name))
    {
        FactAttribute? fact = method.GetCustomAttribute<FactAttribute>();
        if (fact is null && method.GetCustomAttribute<TheoryAttribute>() is null) continue;
        if (fact?.Skip is { Length: > 0 } skipReason && !runSkipped) { skipped++; Console.WriteLine("SKIP " + type.Name + "." + method.Name + ": " + skipReason); continue; }
        IEnumerable<object?[]> cases = method.GetCustomAttributes<InlineDataAttribute>().Select(a => a.GetData(method).FirstOrDefault() ?? Array.Empty<object?>());
        if (!cases.Any()) cases = new[] { Array.Empty<object?>() };
        int caseNo = 0;
        foreach (object?[] caseArgs in cases)
        {
            caseNo++;
            try
            {
                object? instance = method.IsStatic ? null : Activator.CreateInstance(type);
                object? result = method.Invoke(instance, caseArgs);
                if (result is Task task) task.GetAwaiter().GetResult();
                passed++;
                Console.WriteLine("PASS " + type.Name + "." + method.Name);
            }
            catch (Exception ex)
            {
                failed++;
                Exception inner = ex is TargetInvocationException tie && tie.InnerException is not null ? tie.InnerException : ex;
                Console.WriteLine("FAIL " + type.Name + "." + method.Name + "[" + caseNo + "]: " + inner.GetType().Name + ": " + inner.Message);
            }
        }
    }
}
Console.WriteLine("passed=" + passed + " failed=" + failed + " skipped=" + skipped);
return failed == 0 ? 0 : 1;
