#import "ToolArguments.h"
#import <math.h>

static NSArray *Array(id value) { return [value isKindOfClass:NSArray.class] ? value : @[]; }
static NSDictionary *Object(id value) { return [value isKindOfClass:NSDictionary.class] ? value : nil; }

static id Resolve(id root, NSString *ref) {
    if (![ref isKindOfClass:NSString.class]) return nil;
    if ([ref isEqual:@"#"]) return root;
    if (![ref hasPrefix:@"#/"]) return nil;
    id node = root;
    NSString *pointer = [[ref substringFromIndex:2] stringByRemovingPercentEncoding];
    for (NSString *part in [pointer componentsSeparatedByString:@"/"]) {
        NSString *key = [[part stringByReplacingOccurrencesOfString:@"~1" withString:@"/"]
                         stringByReplacingOccurrencesOfString:@"~0" withString:@"~"];
        node = Object(node)[key];
    }
    return node;
}

static double Number(NSDictionary *schema, NSString *key, double fallback) {
    id n = schema[key];
    return [n isKindOfClass:NSNumber.class] ? [n doubleValue] : fallback;
}

static id Sample(id definition, NSDictionary *root, NSUInteger depth, NSUInteger *budget) {
    if (depth > 20 || !*budget) return nil;
    --*budget;
    if ([definition isKindOfClass:NSNumber.class]) return [definition boolValue] ? @"example" : nil;
    NSDictionary *s = Object(definition);
    if (!s) return nil;

    if (s[@"const"]) return s[@"const"];
    NSArray *choices = Array(s[@"enum"]);
    for (id hint in [Array(s[@"examples"]) arrayByAddingObjectsFromArray:s[@"default"] ? @[s[@"default"]] : @[]]) {
        if (!choices.count || [choices containsObject:hint]) return hint;
    }
    if (s[@"enum"]) return choices.firstObject;

    // Avoid presenting guesses for compound constraints as runnable examples.
    for (NSString *key in @[@"not", @"if", @"allOf", @"contains", @"dependentSchemas", @"dependentRequired", @"propertyNames"])
        if (s[key]) return nil;

    if (s[@"$ref"]) {
        NSDictionary *target = Object(Resolve(root, s[@"$ref"]));
        if (!target) return nil;
        NSMutableDictionary *merged = target.mutableCopy;
        for (NSString *key in s) {
            if ([key isEqual:@"$ref"] || [key isEqual:@"$defs"] || [key isEqual:@"definitions"]) continue;
            if (merged[key] && ![merged[key] isEqual:s[key]]) return nil;
            merged[key] = s[key];
        }
        return Sample(merged, root, depth + 1, budget);
    }
    for (NSString *key in @[@"oneOf", @"anyOf"]) {
        if (!s[key]) continue;
        for (id branch in Array(s[key])) {
            if ([Object(branch)[@"type"] isEqual:@"null"]) continue;
            NSMutableDictionary *composed = s.mutableCopy;
            [composed removeObjectForKey:key];
            if (!Object(branch)) continue;
            [composed addEntriesFromDictionary:branch];
            id value = Sample(composed, root, depth + 1, budget);
            if (value) return value;
        }
        return nil;
    }

    id type = s[@"type"];
    if ([type isKindOfClass:NSArray.class]) {
        for (NSString *t in type) if (![t isEqual:@"null"]) {
            NSMutableDictionary *typed = s.mutableCopy;
            typed[@"type"] = t;
            id value = Sample(typed, root, depth + 1, budget);
            if (value) return value;
        }
        return [type containsObject:@"null"] ? NSNull.null : nil;
    }
    if (!type) type = (s[@"properties"] || depth == 0) ? @"object" : s[@"items"] ? @"array" : @"string";
    if ([type isEqual:@"object"]) {
        NSDictionary *props = Object(s[@"properties"]);
        NSArray *required = Array(s[@"required"]);
        for (id key in required) if (![key isKindOfClass:NSString.class]) return nil;
        NSMutableDictionary *result = [NSMutableDictionary dictionary];
        NSMutableOrderedSet *keys = [NSMutableOrderedSet orderedSetWithArray:required];
        [keys addObjectsFromArray:[props.allKeys sortedArrayUsingSelector:@selector(compare:)] ?: @[]];
        double max = MIN(Number(s, @"maxProperties", 128), 128);
        if ((NSInteger)required.count > max) return nil;
        for (NSString *key in keys) {
            if ((NSInteger)result.count >= max || !*budget) break;
            id sub = props[key] ?: s[@"additionalProperties"] ?: @YES;
            id value = Sample(sub, root, depth + 1, budget);
            if (value) result[key] = value;
        }
        if (![[NSSet setWithArray:required] isSubsetOfSet:[NSSet setWithArray:result.allKeys]]) return nil;
        return result.count >= Number(s, @"minProperties", 0) ? result : nil;
    }
    if ([type isEqual:@"array"]) {
        double count = MAX(1, Number(s, @"minItems", 0));
        count = MIN(count, Number(s, @"maxItems", count));
        if (count > 32 || count < Number(s, @"minItems", 0)) return nil;
        NSMutableArray *result = [NSMutableArray array];
        NSArray *prefix = Array(s[@"prefixItems"]);
        for (NSInteger i = 0; i < count; i++) {
            id item = Sample(i < (NSInteger)prefix.count ? prefix[i] : s[@"items"] ?: @YES, root, depth + 1, budget);
            if (!item || ([s[@"uniqueItems"] isEqual:@YES] && [result containsObject:item]))
                return result.count >= Number(s, @"minItems", 0) ? result : nil;
            [result addObject:item];
        }
        return result;
    }
    if ([type isEqual:@"boolean"]) return @NO;
    if ([type isEqual:@"null"]) return NSNull.null;
    if ([type isEqual:@"integer"] || [type isEqual:@"number"]) {
        double lower = Number(s, @"minimum", -INFINITY), upper = Number(s, @"maximum", INFINITY);
        double lo = Number(s, @"exclusiveMinimum", -INFINITY), hi = Number(s, @"exclusiveMaximum", INFINITY);
        lower = MAX(lower, isfinite(lo) ? nextafter(lo, INFINITY) : lo);
        upper = MIN(upper, isfinite(hi) ? nextafter(hi, -INFINITY) : hi);
        double v = MIN(MAX(1., lower), upper);
        double step = Number(s, @"multipleOf", [type isEqual:@"integer"] ? 1. : 0.);
        if (step > 0) {
            v = ceil(v / step) * step;
            if (v > upper) v = floor(upper / step) * step;
        }
        return isfinite(v) && v >= lower && v <= upper && (![type isEqual:@"integer"] || floor(v) == v) ? @(v) : nil;
    }
    if (![type isEqual:@"string"]) return nil;
    NSDictionary *formats = @{@"email":@"user@example.com", @"hostname":@"example.com", @"uri":@"https://example.com/",
        @"uri-reference":@"/example", @"date":@"2026-01-01", @"date-time":@"2026-01-01T12:00:00Z", @"time":@"12:00:00Z",
        @"uuid":@"123e4567-e89b-42d3-a456-426614174000", @"ipv4":@"192.0.2.1", @"ipv6":@"2001:db8::1"};
    NSString *str = s[@"format"] ? formats[s[@"format"]] : @"example";
    if (!str) return nil;
    double min = Number(s, @"minLength", 0), max = MIN(Number(s, @"maxLength", 1024), 1024);
    if (min > max || max < 0) return nil;
    if (s[@"format"] && ((NSInteger)str.length < min || (NSInteger)str.length > max)) return nil;
    if ((NSInteger)str.length < min) str = [str stringByPaddingToLength:min withString:@"x" startingAtIndex:0];
    if ((NSInteger)str.length > max) str = [str substringToIndex:max];
    if (s[@"pattern"]) return nil; // A server example or default can supply a pattern-specific value.
    return str;
}

NSDictionary *HubExampleArguments(id schema) {
    NSUInteger budget = 512;
    return Object(Sample(schema, Object(schema), 0, &budget));
}

// The terminal editor uses the same examples as the AppKit tool inspector.
char *hub_example_json(const unsigned char *bytes, size_t length) {
    @autoreleasepool {
        NSData *data = [NSData dataWithBytes:bytes length:length];
        id schema = [NSJSONSerialization JSONObjectWithData:data options:0 error:nil];
        NSDictionary *arguments = HubExampleArguments(schema);
        if (!arguments) return NULL;
        NSData *json = [NSJSONSerialization dataWithJSONObject:arguments options:0 error:nil];
        return json ? strndup(json.bytes, json.length) : NULL;
    }
}
