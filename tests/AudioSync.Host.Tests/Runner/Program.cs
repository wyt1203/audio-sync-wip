using System.Reflection;
using Xunit;

Assembly tests = Assembly.Load("AudioSync.Host.Tests");
int passed = 0, failed = 0;
foreach (Type type in tests.GetTypes().Where(t => t.IsClass && t.IsPublic && !t.IsAbstract).OrderBy(t => t.FullName))
{
    foreach (MethodInfo method in type.GetMethods(BindingFlags.Public | BindingFlags.Instance | BindingFlags.Static).OrderBy(m => m.Name))
    {
        if (method.GetCustomAttribute<FactAttribute>() is null && method.GetCustomAttribute<TheoryAttribute>() is null) continue;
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
                Console.WriteLine($"PASS {type.Name}.{method.Name}[{caseNo}]");
            }
            catch (Exception ex)
            {
                failed++;
                Exception inner = ex is TargetInvocationException tie && tie.InnerException is not null ? tie.InnerException : ex;
                Console.WriteLine($"FAIL {type.Name}.{method.Name}[{caseNo}]: {inner.GetType().Name}: {inner.Message}");
            }
        }
    }
}
Console.WriteLine($"passed={passed} failed={failed}");
return failed == 0 ? 0 : 1;