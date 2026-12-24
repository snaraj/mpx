#import <Cocoa/Cocoa.h>
static NSColor *color(unsigned n) {return [NSColor colorWithSRGBRed:(n>>16)/255.0 green:((n>>8)&255)/255.0 blue:(n&255)/255.0 alpha:1.0];}
int main(void) { @autoreleasepool {
for (NSNumber *number in @[@16,@32,@128,@256,@512]) { for(int scale=1;scale<=2;scale++){
  int n=number.intValue, side=n*scale;
  NSBitmapImageRep *rep=[[NSBitmapImageRep alloc] initWithBitmapDataPlanes:NULL pixelsWide:side pixelsHigh:side bitsPerSample:8 samplesPerPixel:4 hasAlpha:YES isPlanar:NO colorSpaceName:NSCalibratedRGBColorSpace bytesPerRow:0 bitsPerPixel:0];
  [NSGraphicsContext saveGraphicsState]; NSGraphicsContext.currentContext=[NSGraphicsContext graphicsContextWithBitmapImageRep:rep];
  CGContextRef c=NSGraphicsContext.currentContext.CGContext; CGContextScaleCTM(c,side/1024.,side/1024.);
  NSBezierPath *s=[NSBezierPath bezierPathWithRoundedRect:NSMakeRect(64,64,896,896) xRadius:206 yRadius:206];
  [[[NSGradient alloc] initWithStartingColor:color(0xff7342) endingColor:color(0xc92b09)] drawInBezierPath:s angle:-65];
  [color(0x18191a) setFill]; [[NSBezierPath bezierPathWithOvalInRect:NSMakeRect(146,146,732,732)] fill];
  for(int d=0;d<6;d++){[color(0x393939) setStroke]; NSBezierPath *groove=[NSBezierPath bezierPathWithOvalInRect:NSInsetRect(NSMakeRect(146,146,732,732),21+d*15,21+d*15)];groove.lineWidth=4;[groove stroke];}
  int h[]={128,268,424,174,333,178};
  for(int i=0;i<6;i++){[color(i==2?0xff6b38:0xfff3d9) setFill];[[NSBezierPath bezierPathWithRoundedRect:NSMakeRect(274+i*85,512-h[i]/2,51,h[i]) xRadius:25.5 yRadius:25.5] fill];}
  [NSGraphicsContext restoreGraphicsState];
  NSString *p=[NSString stringWithFormat:@"Mark.iconset/icon_%dx%d%@.png",n,n,scale==2?@"@2x":@""];
  if (![[rep representationUsingType:NSBitmapImageFileTypePNG properties:@{}] writeToFile:p atomically:YES])return 2;
}}}return 0;}
